//! Saved, local-only launch settings. Process operations never run on the worker thread.
use super::seika;
use crate::config::{
    AppConfig, MascotId, TtsBackendKind, TtsBackendKind::AssistantSeika, TtsOptions,
};
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::time::{sleep_until, timeout_at, Instant};
use tokio_util::sync::CancellationToken;

const CONTROL_LIMIT: Duration = Duration::from_secs(55);
const COOLDOWN: Duration = Duration::from_secs(30);
const VOICE_SETTLE_DELAY: Duration = Duration::from_secs(10);

#[derive(Clone, PartialEq)]
pub(crate) struct Intent {
    paths: [String; 3],
    origin: String,
    user: Option<String>,
}

impl Intent {
    pub(crate) fn saved(cfg: &AppConfig) -> Option<Self> {
        let o = &cfg.tts.options;
        let paths = [
            o.voiceroid2_path.trim().to_owned(),
            o.assistant_seika_path.trim().to_owned(),
            o.seika_ctl_path.trim().to_owned(),
        ];
        if paths.iter().all(String::is_empty) || !cfg.active_engine(AssistantSeika) {
            return None;
        }
        Some(Self {
            paths,
            origin: seika::origin(&o.assistant_seika_url)?,
            user: seika::username(&o.assistant_seika_username),
        })
    }

    pub(crate) fn after_save(old: &AppConfig, new: &AppConfig, imported: bool) -> Option<Self> {
        if imported {
            return None;
        }
        let next = Self::saved(new)?;
        let o = &old.tts.options;
        let changed = next
            .paths
            .iter()
            .zip([
                &o.voiceroid2_path,
                &o.assistant_seika_path,
                &o.seika_ctl_path,
            ])
            .any(|(a, b)| !a.is_empty() && a != b.trim());
        (!old.active_engine(AssistantSeika) || changed).then_some(next)
    }

    fn matches(&self, opt: &TtsOptions) -> bool {
        seika::origin(&opt.assistant_seika_url).as_ref() == Some(&self.origin)
            && self.user.is_some()
            && self.user == seika::username(&opt.assistant_seika_username)
    }

    pub(crate) fn is_current(&self, cfg: &AppConfig, scope: LaunchScope) -> bool {
        if Self::saved(cfg).as_ref() != Some(self) {
            return false;
        }
        let backend = cfg.tts.backend;
        match scope {
            LaunchScope::Background => true,
            LaunchScope::Comment(None) => backend == AssistantSeika,
            LaunchScope::Comment(Some(id)) => {
                backend != TtsBackendKind::None
                    && cfg.mascot.characters[id].enabled
                    && backend.slot(id, &cfg.mascot) == AssistantSeika
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum LaunchScope {
    Background,
    Comment(Option<MascotId>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Product {
    Voice,
    Seika,
}
impl Product {
    const ALL: [Self; 2] = [Self::Voice, Self::Seika];
    fn name(self) -> &'static str {
        match self {
            Self::Voice => "VOICEROID2",
            Self::Seika => "AssistantSeika",
        }
    }
    fn basename(self) -> &'static str {
        match self {
            Self::Voice => "VoiceroidEditor.exe",
            Self::Seika => "AssistantSeika.exe",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    NotConfigured,
    Unsupported,
    Cancelled,
    AlreadyRunning,
    Launched,
    CoolingDown(bool),
    InvalidPath,
    ProcessCheckFailed,
    SpawnFailed,
}
impl Outcome {
    fn hint(self, product: Product) -> Option<String> {
        let reason = match self {
            Self::InvalidPath => "実行ファイルのフルパスを確認してください",
            Self::ProcessCheckFailed => "起動状態を確認できません。手動で起動してください",
            Self::SpawnFailed | Self::CoolingDown(false) => {
                "起動に失敗しました。手動で起動してください"
            }
            _ => return None,
        };
        Some(format!("{}: {reason}。", product.name()))
    }
    fn viable(self) -> bool {
        matches!(
            self,
            Self::AlreadyRunning | Self::Launched | Self::CoolingDown(true)
        )
    }
}

trait Processes: Send + Sync {
    fn control(&self, _: &Path, _: Stage) -> io::Result<Box<dyn ControlProcess>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn supported(&self) -> bool {
        true
    }
    fn resolve(&self, path: &Path) -> io::Result<PathBuf> {
        let valid = |p: &Path| {
            p.is_absolute() && p.extension().is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        };
        if !valid(path) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let exe = path.canonicalize()?;
        if !valid(&exe) || !exe.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(self.launch_path(exe))
    }
    fn launch_path(&self, exe: PathBuf) -> PathBuf {
        exe
    }
    fn running(&self, product: Product, path: &Path, exe: &Path) -> io::Result<bool>;
    fn spawn(&self, command: &mut Command) -> io::Result<()> {
        command.spawn().map(drop)
    }
}

struct Native;
impl Processes for Native {
    #[cfg(windows)]
    fn launch_path(&self, exe: PathBuf) -> PathBuf {
        ctl_windows::launch_path(exe)
    }
    #[cfg(windows)]
    fn control(&self, exe: &Path, stage: Stage) -> io::Result<Box<dyn ControlProcess>> {
        ctl_windows::start(exe, stage)
    }
    fn supported(&self) -> bool {
        cfg!(windows)
    }
    #[cfg(not(windows))]
    fn running(&self, _: Product, _: &Path, _: &Path) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }
    #[cfg(windows)]
    fn running(&self, product: Product, path: &Path, exe: &Path) -> io::Result<bool> {
        windows::running(product, path, exe)
    }
}

fn normalized(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_start_matches(r"\\?\")
        .to_lowercase()
}

#[cfg(windows)]
type FileIdentity = (u32, u32, u32);
#[cfg(unix)]
type FileIdentity = (u64, u64);

#[cfg(unix)]
fn file_identity(path: &Path) -> io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;

    let metadata = path.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(any(windows, test))]
fn matches_process(
    product: Product,
    path: &Path,
    exe: &Path,
    target_id: Option<FileIdentity>,
    name: &str,
    image: Option<&Path>,
) -> bool {
    let name = name.to_lowercase();
    name == product.basename().to_lowercase()
        || [path, exe].iter().any(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().to_lowercase() == name)
        })
        || image.is_some_and(|img| {
            normalized(img) == normalized(exe)
                || (target_id.is_some() && file_identity(img).ok() == target_id)
        })
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{mem::MaybeUninit, os::windows::io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::*,
        Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION},
        System::{Diagnostics::ToolHelp::*, Threading::*},
    };

    pub(super) fn file_identity(path: &Path) -> io::Result<FileIdentity> {
        let file = std::fs::File::open(path)?;
        let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // The file owns the live handle. Windows initializes info on success.
        let info = unsafe {
            if GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) == 0 {
                return Err(io::Error::last_os_error());
            }
            info.assume_init()
        };
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }

    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    fn image(pid: u32, buf: &mut [u16]) -> Option<PathBuf> {
        // Protected processes and processes that already exited may only have a snapshot name.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let process = Owned(h);
            let mut n = buf.len() as u32;
            if QueryFullProcessImageNameW(process.0, 0, buf.as_mut_ptr(), &mut n) == 0 {
                return None;
            }
            Some(String::from_utf16_lossy(&buf[..n as usize]).into())
        }
    }
    pub(super) fn running(product: Product, path: &Path, exe: &Path) -> io::Result<bool> {
        let target_id = file_identity(path).ok();
        // Snapshot and process handles have separate lifetimes. Only NO_MORE_FILES
        // after a successful first record is evidence of a complete negative scan.
        unsafe {
            let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if h == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let snapshot = Owned(h);
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of_val(&entry) as u32;
            if Process32FirstW(snapshot.0, &mut entry) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut buf = vec![0; 32768];
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&x| x == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if matches_process(
                    product,
                    path,
                    exe,
                    target_id,
                    &name,
                    image(entry.th32ProcessID, &mut buf).as_deref(),
                ) {
                    return Ok(true);
                }
                if Process32NextW(snapshot.0, &mut entry) == 0 {
                    let e = io::Error::last_os_error();
                    return if e.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                        Ok(false)
                    } else {
                        Err(e)
                    };
                }
            }
        }
    }
}

#[cfg(windows)]
use windows::file_identity;

#[cfg(windows)]
mod ctl_windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    WaitBoot,
    ProdScan,
    BootHttp,
}
impl Stage {
    const ALL: [Self; 3] = [Self::WaitBoot, Self::ProdScan, Self::BootHttp];
    fn args(self) -> &'static str {
        match self {
            Self::WaitBoot => "waitboot 20",
            Self::ProdScan => "prodscan",
            Self::BootHttp => "boothttp",
        }
    }
    fn limit(self) -> Duration {
        Duration::from_secs(match self {
            Self::WaitBoot => 22,
            Self::ProdScan => 15,
            Self::BootHttp => 8,
        })
    }
}

#[derive(Debug, PartialEq)]
enum Failure {
    Missing,
    Invalid,
    Spawn(Option<i32>),
    Exit(u32),
    Timeout,
    Cancelled,
    Reap,
    Http,
}

#[derive(Default)]
struct ControlState {
    finished: Option<Instant>,
    disabled: bool,
}

struct ControlRun {
    intent: Intent,
    token: CancellationToken,
    validated: AtomicBool,
}

// Move the lease into the blocking task before creating a process. Dropping
// the async caller can request cancellation but cannot unlock a live Job.
struct Lease {
    state: tokio::sync::OwnedMutexGuard<ControlState>,
    launcher: Arc<SeikaLauncher>,
    attempted: bool,
}
impl Drop for Lease {
    fn drop(&mut self) {
        if self.attempted {
            self.state.finished = Some((self.launcher.now)());
        }
    }
}

trait ControlProcess {
    fn poll(&self) -> io::Result<Option<u32>>;
    // Must also drain descendants on a normal exit.
    fn reap(&self) -> io::Result<()>;
}

impl Request {
    fn warn_control(&self, stage: Stage, failure: Failure) {
        let reason = match failure {
            Failure::Missing => {
                "同梱版が見つかりません。手動で製品をスキャンし、HTTP を起動してください"
            }
            Failure::Invalid => "実行ファイルのフルパスを確認してください",
            Failure::Spawn(_) => "起動できませんでした",
            Failure::Exit(_) => "異常終了しました",
            Failure::Timeout => "制限時間を超えました",
            Failure::Cancelled => return,
            Failure::Reap => "終了を確認できないため、自動制御を停止しました",
            Failure::Http => "HTTP の応答を確認できませんでした",
        };
        tracing::warn!(?stage, ?failure, "SeikaCtl");
        let now = (self.launcher.now)();
        let mut last = self.launcher.ctl_notice.lock().unwrap();
        if failure != Failure::Reap && last.is_some_and(|at| now.duration_since(at) < COOLDOWN) {
            return;
        }
        *last = Some(now);
        drop(last);
        (self.notify)(format!("SeikaCtl ({}): {reason}。", stage.args()));
    }

    fn resolve_control(&self) -> Result<PathBuf, Failure> {
        let os = &self.launcher.os;
        let mut gui = [None, None];
        for (slot, path) in gui.iter_mut().zip(&self.intent.paths) {
            if !path.is_empty() {
                *slot = Some(os.resolve(Path::new(path)).map_err(|_| Failure::Invalid)?);
            }
        }
        let explicit = &self.intent.paths[2];
        let exe = if explicit.is_empty() {
            let parent = gui[1]
                .as_ref()
                .and_then(|p| p.parent())
                .ok_or(Failure::Missing)?;
            os.resolve(&parent.join("SeikaCtl.exe")).map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    Failure::Missing
                } else {
                    Failure::Invalid
                }
            })?
        } else {
            os.resolve(Path::new(explicit))
                .map_err(|_| Failure::Invalid)?
        };
        for path in [Path::new(explicit), exe.as_path()] {
            if path.file_name().is_some_and(|name| {
                Product::ALL
                    .iter()
                    .any(|p| name.eq_ignore_ascii_case(p.basename()))
            }) {
                return Err(Failure::Invalid);
            }
        }
        let id = file_identity(&exe).map_err(|_| Failure::Invalid)?;
        for path in gui.iter().flatten() {
            if normalized(path) == normalized(&exe)
                || file_identity(path).map_err(|_| Failure::Invalid)? == id
            {
                return Err(Failure::Invalid);
            }
        }
        Ok(exe)
    }

    fn run_stage(
        &self,
        lease: &mut Lease,
        stage: Stage,
        run: &ControlRun,
        deadline: Instant,
    ) -> Result<(), Failure> {
        let check = || {
            if Instant::now() >= deadline {
                Err(Failure::Timeout)
            } else if !self.valid(&run.token) {
                Err(Failure::Cancelled)
            } else {
                Ok(())
            }
        };
        check()?;
        let exe = self.resolve_control()?;
        check()?;
        run.validated.store(true, Ordering::Relaxed);
        lease.attempted = true;
        let process = self
            .launcher
            .os
            .control(&exe, stage)
            .map_err(|e| Failure::Spawn(e.raw_os_error()))?;
        let result = loop {
            if let Err(reason) = check() {
                break Err(reason);
            }
            match process.poll() {
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Ok(Some(0)) => break Ok(()),
                Ok(Some(code)) => break Err(Failure::Exit(code)),
                Err(_) => break Err(Failure::Reap),
            }
        };
        if process.reap().is_err() || result == Err(Failure::Reap) {
            lease.state.disabled = true;
            return Err(Failure::Reap);
        }
        result
    }

    // Comments never queue behind an existing supervisor. Reserve the gate
    // before spawning so shutdown also observes a task that has yet to run.
    fn start_control(&self, app_cancel: &CancellationToken) -> Option<Arc<ControlRun>> {
        let Ok(state) = self.launcher.control.clone().try_lock_owned() else {
            return self
                .launcher
                .active_control
                .lock()
                .unwrap()
                .as_ref()
                .filter(|run| run.intent == self.intent && !run.token.is_cancelled())
                .cloned();
        };
        let mut owner = self.clone();
        owner.scope = LaunchScope::Background;
        let run = owner.register_control(&state, app_cancel)?;
        let control = run.clone();
        let done = run.token.clone().drop_guard();
        let deadline = Instant::now() + CONTROL_LIMIT;
        tokio::spawn(async move {
            let _done = done;
            owner.supervise(state, &run, deadline).await;
        });
        Some(control)
    }

    async fn control(&self, cancel: &CancellationToken, deadline: Instant) {
        let state = tokio::select! {
            _ = cancel.cancelled() => return,
            _ = self.launcher.stop.cancelled() => return,
            _ = sleep_until(deadline) => return,
            state = self.launcher.control.clone().lock_owned() => state,
        };
        let Some(run) = self.register_control(&state, cancel) else {
            return;
        };
        let _done = run.token.clone().drop_guard();
        self.supervise(state, &run, deadline).await;
    }

    fn register_control(
        &self,
        state: &ControlState,
        cancel: &CancellationToken,
    ) -> Option<Arc<ControlRun>> {
        if state.disabled
            || !self.valid(cancel)
            || state
                .finished
                .is_some_and(|at| (self.launcher.now)().duration_since(at) < COOLDOWN)
        {
            return None;
        }
        let run = Arc::new(ControlRun {
            intent: self.intent.clone(),
            token: cancel.child_token(),
            validated: AtomicBool::new(false),
        });
        // The process gate can stay locked while a cancelled supervisor's job reaps.
        *self.launcher.active_control.lock().unwrap() = Some(run.clone());
        Some(run)
    }

    async fn supervise(
        &self,
        state: tokio::sync::OwnedMutexGuard<ControlState>,
        run: &Arc<ControlRun>,
        deadline: Instant,
    ) {
        let token = &run.token;
        let sequence = async {
            let mut lease = Lease {
                state,
                launcher: self.launcher.clone(),
                attempted: false,
            };
            for stage in Stage::ALL {
                if !self.valid(token) || seika::reachable(&self.intent.origin).await {
                    return;
                }
                let request = self.clone();
                let run = run.clone();
                let until = deadline.min(Instant::now() + stage.limit());
                let result = tokio::task::spawn_blocking(move || {
                    if let Err(reason) = request.run_stage(&mut lease, stage, &run, until) {
                        request.warn_control(stage, reason);
                        return None;
                    }
                    Some(lease)
                })
                .await;
                let Ok(Some(next)) = result else { return };
                lease = next;
            }
            let until = deadline.min(Instant::now() + Duration::from_secs(4));
            let probe = async {
                while self.valid(token) {
                    if seika::reachable(&self.intent.origin).await {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            };
            if timeout_at(until, probe).await.is_err() {
                self.warn_control(Stage::BootHttp, Failure::Http);
            }
        };
        tokio::select! {
            biased;
            _ = token.cancelled() => (),
            _ = self.launcher.stop.cancelled() => (),
            _ = sequence => (),
            _ = sleep_until(deadline) => (),
        }
    }
}

type Gate = Mutex<Option<(Instant, bool)>>;
type GuiGate = tokio::sync::OwnedMutexGuard<()>;
type GuiResult = ([Outcome; 2], bool);

enum GuiLaunch {
    Finished(GuiResult),
    Settling(Instant, Option<PathBuf>),
}

struct RecoveryWindow {
    intent: Intent,
    start: Instant,
    completed: bool,
}

pub(crate) struct SeikaLauncher {
    os: Arc<dyn Processes>,
    stop: CancellationToken,
    gui_gate: Arc<tokio::sync::Mutex<()>>,
    voice_settle_delay: Duration,
    control: Arc<tokio::sync::Mutex<ControlState>>,
    active_control: Mutex<Option<Arc<ControlRun>>>,
    ctl_notice: Mutex<Option<Instant>>,
    gates: [Gate; 2],
    notices: Mutex<[Option<Instant>; 2]>,
    windows: Mutex<Vec<RecoveryWindow>>,
    now: Arc<dyn Fn() -> Instant + Send + Sync>,
}
impl Default for SeikaLauncher {
    fn default() -> Self {
        Self {
            os: Arc::new(Native),
            stop: CancellationToken::new(),
            gui_gate: Default::default(),
            voice_settle_delay: VOICE_SETTLE_DELAY,
            control: Default::default(),
            active_control: Default::default(),
            ctl_notice: Default::default(),
            gates: Default::default(),
            notices: Default::default(),
            windows: Default::default(),
            now: Arc::new(Instant::now),
        }
    }
}

impl SeikaLauncher {
    pub(crate) async fn shutdown(&self) {
        self.stop.cancel();
        drop(self.control.lock().await);
    }

    fn recovery_deadlines(&self, intent: &Intent, now: Instant) -> Option<(Instant, Instant)> {
        let mut windows = self.windows.lock().unwrap();
        windows.retain(|w| now < w.start + COOLDOWN);
        let window = match windows.iter_mut().find(|w| &w.intent == intent) {
            Some(w) => w,
            None => {
                windows.push(RecoveryWindow {
                    intent: intent.clone(),
                    start: now,
                    completed: false,
                });
                windows.last_mut().unwrap()
            }
        };
        let cutoff = window.start + Duration::from_secs(8);
        let end = window.start + Duration::from_secs(10);
        if now >= end || (now >= cutoff && window.completed) {
            return None;
        }
        // A dropped future leaves the original deadline open for the next job.
        window.completed = false;
        Some((cutoff, end))
    }
}

#[derive(Clone)]
pub(crate) struct Request {
    launcher: Arc<SeikaLauncher>,
    intent: Intent,
    current: Arc<dyn Fn(&Intent, LaunchScope) -> bool + Send + Sync>,
    scope: LaunchScope,
    notify: Arc<dyn Fn(String) + Send + Sync>,
}
impl Request {
    pub(crate) fn new(
        launcher: Arc<SeikaLauncher>,
        intent: Intent,
        current: impl Fn(&Intent, LaunchScope) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            launcher,
            intent,
            current: Arc::new(current),
            scope: LaunchScope::Background,
            notify: Arc::new(|_| {}),
        }
    }
    pub(crate) fn with_notice(mut self, notify: impl Fn(String) + Send + Sync + 'static) -> Self {
        self.notify = Arc::new(notify);
        self
    }
    pub(super) fn for_comment(mut self, character: Option<MascotId>) -> Self {
        self.scope = LaunchScope::Comment(character);
        self
    }
    fn valid(&self, cancel: &CancellationToken) -> bool {
        !self.launcher.stop.is_cancelled()
            && !cancel.is_cancelled()
            && (self.current)(&self.intent, self.scope)
            && !cancel.is_cancelled()
    }
    fn start(
        &self,
        p: Product,
        cancel: &CancellationToken,
        reachable: bool,
        previous: Option<PathBuf>,
    ) -> (Outcome, Option<PathBuf>) {
        use Outcome::*;
        let i = p as usize;
        let path = Path::new(&self.intent.paths[i]);
        let launcher = &self.launcher;
        let failure = |code: Outcome, e: io::Error| {
            tracing::warn!(target_product=?p,?code,os_error=?e.raw_os_error());
            code
        };
        let exe = match launcher.os.resolve(path) {
            Ok(exe) => exe,
            Err(e) => return (failure(InvalidPath, e), None),
        };
        if let Some(previous) = previous {
            if normalized(&previous) == normalized(&exe) {
                return (InvalidPath, None);
            }
            #[cfg(any(windows, unix))]
            match file_identity(&previous).and_then(|a| file_identity(&exe).map(|b| a == b)) {
                Ok(true) => return (InvalidPath, None),
                Err(e) => return (failure(ProcessCheckFailed, e), None),
                Ok(false) => {}
            }
        }
        if reachable {
            return (AlreadyRunning, Some(exe));
        }
        // Keep this lock inside spawn_blocking even if the caller drops the future.
        let mut last = launcher.gates[i].lock().unwrap();
        if !self.valid(cancel) {
            return (Cancelled, None);
        }
        let outcome = match launcher.os.running(p, path, &exe) {
            Err(e) => failure(ProcessCheckFailed, e),
            Ok(true) => AlreadyRunning,
            Ok(false) => {
                if !self.valid(cancel) {
                    return (Cancelled, None);
                }
                let now = (launcher.now)();
                if let Some((_, success)) =
                    last.filter(|(at, _)| now.duration_since(*at) < COOLDOWN)
                {
                    CoolingDown(success)
                } else {
                    let mut cmd = Command::new(&exe);
                    cmd.current_dir(exe.parent().unwrap());
                    *last = Some((now, false));
                    match launcher.os.spawn(&mut cmd) {
                        Ok(()) => {
                            *last = Some((now, true));
                            Launched
                        }
                        Err(e) => failure(SpawnFailed, e),
                    }
                }
            }
        };
        (outcome, Some(exe))
    }

    #[cfg(test)]
    async fn ensure(&self, cancel: &CancellationToken, responded: bool) -> [Outcome; 2] {
        self.gui(cancel, responded).await.0
    }

    async fn launch_gui(
        &self,
        product: Product,
        cancel: &CancellationToken,
        responded: bool,
        previous: Option<PathBuf>,
    ) -> (Outcome, Option<PathBuf>) {
        if self.intent.paths[product as usize].is_empty() {
            return (Outcome::NotConfigured, None);
        }
        if !self.valid(cancel) {
            return (Outcome::Cancelled, None);
        }
        let request = self.clone();
        let token = cancel.child_token();
        let _drop = token.clone().drop_guard();
        tokio::task::spawn_blocking(move || request.start(product, &token, responded, previous))
            .await
            .unwrap_or((Outcome::ProcessCheckFailed, None))
    }

    async fn lock_gui(&self, cancel: &CancellationToken) -> Option<GuiGate> {
        // Another request must not start Seika while this one is settling VOICEROID2.
        tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            _ = self.launcher.stop.cancelled() => None,
            gate = self.launcher.gui_gate.clone().lock_owned() => Some(gate),
        }
    }

    async fn gui(&self, cancel: &CancellationToken, responded: bool) -> GuiResult {
        if !self.launcher.os.supported() {
            return ([Outcome::Unsupported; 2], responded);
        }
        let Some(_gate) = self.lock_gui(cancel).await else {
            return ([Outcome::Cancelled; 2], responded);
        };
        match self.launch_guis(cancel, cancel, responded).await {
            GuiLaunch::Finished(result) => result,
            GuiLaunch::Settling(until, previous) => {
                self.settle_and_launch(cancel, until, previous).await
            }
        }
    }

    // None means the app-owned task will finish the delayed launch and control.
    async fn comment_gui(
        &self,
        cancel: &CancellationToken,
        app_cancel: &CancellationToken,
        responded: bool,
        cutoff: Instant,
    ) -> Result<Option<GuiResult>, ()> {
        if !self.launcher.os.supported() {
            return Ok(Some(([Outcome::Unsupported; 2], responded)));
        }
        // An interrupted comment can leave time for an immediate retry after cutoff.
        let gate = match self.launcher.gui_gate.clone().try_lock_owned() {
            Ok(gate) => gate,
            Err(_) => tokio::select! {
                biased;
                _ = sleep_until(cutoff) => return Err(()),
                gate = self.lock_gui(cancel) => gate.ok_or(())?,
            },
        };
        let request = self.clone();
        let mut owner = self.clone();
        owner.scope = LaunchScope::Background;
        let app_cancel = app_cancel.clone();
        let cancel = cancel.child_token();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let (result, wait) = tokio::sync::oneshot::channel();
        // Own the continuation before starting VOICEROID2. The launch itself
        // still checks the comment, but a successful launch may need to settle.
        tokio::spawn(async move {
            if app_cancel.is_cancelled() {
                return;
            }
            match request.launch_guis(&cancel, &app_cancel, responded).await {
                GuiLaunch::Finished(outcomes) => {
                    drop(gate);
                    let _ = result.send(Some(outcomes));
                }
                GuiLaunch::Settling(until, previous) => {
                    let _ = result.send(None);
                    let (outcomes, responded) =
                        owner.settle_and_launch(&app_cancel, until, previous).await;
                    drop(gate);
                    owner
                        .complete_background(&app_cancel, outcomes, responded, |hint| {
                            (owner.notify)(hint)
                        })
                        .await;
                }
            }
        });
        wait.await.map_err(|_| ())
    }

    async fn launch_guis(
        &self,
        cancel: &CancellationToken,
        settle_cancel: &CancellationToken,
        mut responded: bool,
    ) -> GuiLaunch {
        let (voice, previous) = self.launch_gui(Product::Voice, cancel, false, None).await;
        let delay = self.launcher.voice_settle_delay;
        let settle = voice == Outcome::Launched
            && !delay.is_zero()
            && (!self.intent.paths[1].is_empty() || !self.intent.paths[2].is_empty());
        let until = Instant::now() + delay;
        if (!settle || responded) && !self.valid(cancel) {
            let seika = if self.intent.paths[1].is_empty() && self.intent.paths[2].is_empty() {
                Outcome::NotConfigured
            } else {
                Outcome::Cancelled
            };
            return GuiLaunch::Finished(([voice, seika], responded));
        }
        if !responded && (settle || !self.intent.paths[1].is_empty()) {
            let probe_cancel = if settle { settle_cancel } else { cancel };
            responded = tokio::select! {
                biased;
                _ = probe_cancel.cancelled() => false,
                _ = self.launcher.stop.cancelled() => false,
                responded = seika::reachable(&self.intent.origin) => responded,
            };
        }
        if settle && !responded {
            return GuiLaunch::Settling(until, previous);
        }
        let (seika, _) = self
            .launch_gui(Product::Seika, cancel, responded, previous)
            .await;
        GuiLaunch::Finished(([voice, seika], responded))
    }

    async fn settle_and_launch(
        &self,
        cancel: &CancellationToken,
        until: Instant,
        previous: Option<PathBuf>,
    ) -> ([Outcome; 2], bool) {
        while self.valid(cancel) {
            if Instant::now() >= until {
                let responded = seika::reachable(&self.intent.origin).await;
                let (seika, _) = self
                    .launch_gui(Product::Seika, cancel, responded, previous)
                    .await;
                return ([Outcome::Launched, seika], responded);
            }
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = self.launcher.stop.cancelled() => break,
                _ = sleep_until(until.min(Instant::now() + Duration::from_millis(25))) => {}
            }
        }
        ([Outcome::Launched, Outcome::Cancelled], false)
    }

    fn can_control(&self, results: [Outcome; 2], responded: bool) -> bool {
        !responded
            && results
                .iter()
                .all(|o| o.viable() || *o == Outcome::NotConfigured)
            && (!self.intent.paths[1].is_empty() || !self.intent.paths[2].is_empty())
    }

    pub(crate) async fn background(&self, cancel: &CancellationToken, notify: impl Fn(String)) {
        let (outcomes, responded) = tokio::select! {
            _ = cancel.cancelled() => return,
            result = self.gui(cancel, false) => result,
        };
        self.complete_background(cancel, outcomes, responded, notify)
            .await;
    }

    async fn complete_background(
        &self,
        cancel: &CancellationToken,
        outcomes: [Outcome; 2],
        responded: bool,
        notify: impl Fn(String),
    ) {
        if !self.valid(cancel) {
            return;
        }
        for (p, out) in Product::ALL.into_iter().zip(outcomes) {
            if let Some(hint) = out.hint(p) {
                let now = (self.launcher.now)();
                let mut notices = self.launcher.notices.lock().unwrap();
                let last = &mut notices[p as usize];
                if last.is_some_and(|t| now.duration_since(t) < COOLDOWN) {
                    continue;
                }
                *last = Some(now);
                drop(notices);
                notify(hint);
            }
        }
        if self.can_control(outcomes, responded) {
            self.control(cancel, Instant::now() + CONTROL_LIMIT).await;
        }
    }
}

/// A single FIFO worker uses this window. Dropping an interrupted future leaves
/// the original start time intact for the next job.
pub(super) struct Recovery {
    pub request: Option<Request>,
    pub app_cancel: CancellationToken,
    pub cancel: CancellationToken,
    pub started: bool,
}

impl Recovery {
    pub async fn synthesize(
        &mut self,
        opt: &TtsOptions,
        password: &str,
        cid: Option<u32>,
        text: &str,
    ) -> Result<super::SpeechOutput, (&'static str, String)> {
        let failure = match seika::attempt(opt, password, cid, text, true).await {
            Ok(output) => return Ok(output),
            Err(e) => e,
        };
        let code = failure.code;
        let ordinary = || (code, String::new());
        let responded = code == "speakerNotFound";
        let Some(request) = self
            .request
            .as_ref()
            .filter(|r| (responded || failure.before_headers) && r.intent.matches(opt))
        else {
            return Err(ordinary());
        };
        let Some(cid) = cid else {
            return Err(ordinary());
        };
        self.started = true;
        let now = Instant::now();
        if !request.valid(&self.cancel) {
            return Err(ordinary());
        }
        let Some((cutoff, end)) = request.launcher.recovery_deadlines(&request.intent, now) else {
            return Err(ordinary());
        };
        let mut hint = String::new();
        let recovery = async {
            let gui = request
                .comment_gui(&self.cancel, &self.app_cancel, responded, cutoff)
                .await
                .map_err(|()| code)?;
            let settling = gui.is_none();
            let (results, answered) =
                gui.unwrap_or(([Outcome::Launched, Outcome::NotConfigured], false));
            for (p, out) in Product::ALL.into_iter().zip(results) {
                if let Some(s) = out.hint(p) {
                    hint.push_str(&s);
                }
            }
            let wants_control = !settling && request.can_control(results, answered);
            let control = if wants_control {
                if !request.valid(&self.cancel) {
                    return Err(code);
                }
                request.start_control(&self.app_cancel)
            } else if !results.into_iter().any(Outcome::viable)
                && !(answered
                    && request.launcher.os.supported()
                    && !request.intent.paths[2].is_empty())
            {
                return Err(code);
            } else {
                None
            };
            let ready = loop {
                if Instant::now() >= cutoff {
                    break false;
                }
                if !request.valid(&self.cancel) {
                    return Err(code);
                }
                let deadline = cutoff.min(Instant::now() + Duration::from_millis(750));
                match timeout_at(deadline, seika::ready(opt, password, cid)).await {
                    Ok(Ok(true)) => break true,
                    Ok(Err(e)) if !matches!(e, "unavailable" | "timeout") => return Err(e),
                    _ => sleep_until(cutoff.min(Instant::now() + Duration::from_millis(250))).await,
                }
            };
            if !request.valid(&self.cancel) || Instant::now() >= end {
                return Err(code);
            }
            if !ready && (wants_control || settling) {
                if control.is_some_and(|run| {
                    run.validated.load(Ordering::Relaxed) && !run.token.is_cancelled()
                }) {
                    return Ok(super::SpeechOutput::Nothing);
                }
                return Err(code);
            }
            // 復旧後の SAVE2 は一時エラーでも再送しない。
            seika::attempt(opt, password, Some(cid), text, false)
                .await
                .map_err(|e| e.code)
        };
        let result = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return Ok(super::SpeechOutput::Nothing),
            result = timeout_at(end, recovery) => result.unwrap_or(Err(code)),
        };
        if !self.cancel.is_cancelled() {
            let mut windows = request.launcher.windows.lock().unwrap();
            if let Some(window) = windows.iter_mut().find(|w| w.intent == request.intent) {
                window.completed = true;
            }
        }
        result.map_err(|e| (e, hint))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

    #[derive(Default)]
    pub(crate) struct Fake {
        script: Arc<Script>,
        pub spawns: Mutex<Vec<PathBuf>>,
        cancel_after_spawn: Mutex<Option<CancellationToken>>,
        pub checks: AtomicUsize,
        indeterminate: AtomicBool,
        fail: AtomicBool,
        running: AtomicBool,
    }
    impl Processes for Fake {
        fn control(&self, exe: &Path, stage: Stage) -> io::Result<Box<dyn ControlProcess>> {
            self.script
                .calls
                .lock()
                .unwrap()
                .push((exe.to_owned(), stage));
            let fault = self
                .script
                .fault
                .lock()
                .unwrap()
                .filter(|(s, _)| *s == stage)
                .map(|(_, f)| f);
            if fault == Some(Fault::Spawn) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            assert!(!self.script.alive.swap(true, SeqCst));
            Ok(Box::new(MockJob(self.script.clone(), fault)))
        }
        fn running(&self, _: Product, _: &Path, _: &Path) -> io::Result<bool> {
            self.checks.fetch_add(1, SeqCst);
            if self.indeterminate.load(SeqCst) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(self.running.load(SeqCst))
        }
        fn spawn(&self, cmd: &mut Command) -> io::Result<()> {
            let path = PathBuf::from(cmd.get_program());
            assert_eq!(cmd.get_args().len(), 0);
            assert_eq!(cmd.get_current_dir(), path.parent());
            self.spawns.lock().unwrap().push(path);
            if let Some(cancel) = self.cancel_after_spawn.lock().unwrap().take() {
                cancel.cancel();
            }
            if self.fail.load(SeqCst) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        }
    }

    pub(crate) fn setup(url: &str) -> (tempfile::TempDir, AppConfig, Request, Arc<Fake>) {
        setup_with_options(url, |_, _| {})
    }

    pub(crate) fn setup_with_options(
        url: &str,
        configure: impl FnOnce(&Path, &mut TtsOptions),
    ) -> (tempfile::TempDir, AppConfig, Request, Arc<Fake>) {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = AppConfig::default();
        cfg.tts.backend = AssistantSeika;
        cfg.credentials.assistant_seika_password = "test-only".into();
        let o = &mut cfg.tts.options;
        o.assistant_seika_url = url.into();
        o.assistant_seika_cid = Some(0);
        let path = |name: &str| {
            let file = dir.path().join(name);
            std::fs::write(&file, []).unwrap();
            format!("  {}  ", file.display())
        };
        o.voiceroid2_path = path("音 声.EXE");
        o.assistant_seika_path = path("Seika.exe");
        configure(dir.path(), o);
        let os = Arc::new(Fake::default());
        let launcher = SeikaLauncher {
            os: os.clone(),
            voice_settle_delay: Duration::ZERO,
            ..Default::default()
        };
        let intent = Intent::saved(&cfg).unwrap();
        let request = Request::new(Arc::new(launcher), intent, |_, _| true);
        (dir, cfg, request, os)
    }

    pub(crate) fn use_saved_routing(request: &mut Request, saved: AppConfig) {
        request.current = Arc::new(move |intent, scope| intent.is_current(&saved, scope));
    }

    #[cfg(windows)]
    #[test]
    fn native_snapshot_recognizes_this_test_process() {
        let exe = std::env::current_exe().unwrap();
        assert!(Native.running(Product::Voice, &exe, &exe).unwrap());
    }

    #[test]
    fn normalizes_connection_and_excludes_preview_edits() {
        let (_dir, mut cfg, r, _) = setup("");
        let o = &mut cfg.tts.options;
        o.assistant_seika_url = " HTTP://LOCALHOST:07180/ ".into();
        o.assistant_seika_username.clear();
        assert!(r.intent.matches(o));
        o.assistant_seika_url = seika::legacy_url();
        assert!(!r.intent.matches(o));
        o.assistant_seika_url = "http://localhost:7181".into();
        assert!(!r.intent.matches(o));
        o.assistant_seika_url.clear();
        o.assistant_seika_username = "other".into();
        assert!(!r.intent.matches(o));
    }

    #[test]
    fn process_identity_and_path_validation() {
        let file = Path::new(r"C:\音 声\MyEditor.exe");
        for name in ["MYeditor.ExE", "VoiceroidEditor.EXE"] {
            assert!(matches_process(
                Product::Voice,
                Path::new("MyEditor.exe"),
                file,
                None,
                name,
                None
            ));
        }
        assert!(matches_process(
            Product::Seika,
            file,
            file,
            None,
            "renamed",
            Some(Path::new(r"\\?\c:\音 声\MYEDITOR.EXE"))
        ));
        assert!(!matches_process(
            Product::Seika,
            file,
            file,
            None,
            "different.exe",
            None
        ));
        let (dir, _, _, _) = setup("");
        let bad = dir.path().join("a.cmd");
        std::fs::write(&bad, []).unwrap();
        let folder = dir.path().join("dir.exe");
        std::fs::create_dir(&folder).unwrap();
        for p in [
            bad,
            folder,
            dir.path().join("absent.exe"),
            "relative.exe".into(),
        ] {
            assert!(Native.resolve(&p).is_err());
        }
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn running_image_matches_differently_named_hardlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("A.exe");
        let image = dir.path().join("B.exe");
        std::fs::write(&target, []).unwrap();
        std::fs::hard_link(&target, &image).unwrap();
        let exe = Native.resolve(&target).unwrap();
        let target_id = file_identity(&target).ok();
        assert!(matches_process(
            Product::Voice,
            &target,
            &exe,
            target_id,
            "B.exe",
            Some(&image),
        ));
    }

    #[test]
    fn switching_intents_preserves_exhausted_recovery_until_cooldown() {
        let (_dir, _, r, _) = setup("");
        let a = &r.intent;
        let mut b = a.clone();
        b.paths[0].clear();
        let start = Instant::now();
        let deadlines = |intent, seconds| {
            r.launcher
                .recovery_deadlines(intent, start + Duration::from_secs(seconds))
        };
        assert!(deadlines(a, 0).is_some());
        assert!(deadlines(a, 10).is_none());
        let b_window = deadlines(&b, 25).unwrap();
        assert!(deadlines(a, 29).is_none());
        assert!(deadlines(a, 30).is_some());
        assert_eq!(deadlines(&b, 31), Some(b_window));
    }

    #[tokio::test]
    async fn ordered_independent_attempts_and_concurrent_cooldown() {
        use Outcome::*;
        let (_dir, _, mut r, os) = setup("http://127.0.0.1:1");
        let clock = Arc::new(Mutex::new(Instant::now()));
        let time = clock.clone();
        Arc::get_mut(&mut r.launcher).unwrap().now = Arc::new(move || *time.lock().unwrap());
        let token = CancellationToken::new();
        os.fail.store(true, SeqCst);
        let (a, b) = tokio::join!(r.ensure(&token, false), r.ensure(&token, false));
        for i in 0..2 {
            assert!([a[i], b[i]].contains(&SpawnFailed));
            assert!([a[i], b[i]].contains(&CoolingDown(false)));
        }
        let spawns = os.spawns.lock().unwrap().clone();
        assert_eq!(spawns.len(), 2);
        assert!(spawns[0].ends_with("音 声.EXE"));
        assert!(spawns[1].ends_with("Seika.exe"));
        r.intent.paths.swap(0, 1);
        os.fail.store(false, SeqCst);
        assert_eq!(r.ensure(&token, false).await, [CoolingDown(false); 2]);
        *clock.lock().unwrap() += COOLDOWN;
        assert_eq!(r.ensure(&token, false).await, [Launched; 2]);
        assert_eq!(r.ensure(&token, false).await, [CoolingDown(true); 2]);
        os.running.store(true, SeqCst);
        assert_eq!(r.ensure(&token, false).await, [AlreadyRunning; 2]);
        assert_eq!(os.spawns.lock().unwrap().len(), 4);
    }

    #[tokio::test]
    #[cfg(any(windows, unix))]
    async fn hardlinked_executables_only_launch_the_editor() {
        let (_dir, _, r, os) = setup("http://127.0.0.1:1");
        let editor = Path::new(r.intent.paths[0].trim());
        let seika = Path::new(r.intent.paths[1].trim());
        std::fs::remove_file(seika).unwrap();
        std::fs::hard_link(editor, seika).unwrap();
        let canonical_editor = editor.canonicalize().unwrap();
        assert_ne!(canonical_editor, seika.canonicalize().unwrap());

        assert_eq!(
            r.ensure(&CancellationToken::new(), false).await,
            [Outcome::Launched, Outcome::InvalidPath]
        );
        assert_eq!(*os.spawns.lock().unwrap(), [canonical_editor]);
    }

    #[tokio::test]
    async fn fail_closed_and_rate_limit_safe_notices() {
        use Outcome::*;
        let (_dir, _, mut r, os) = setup("");
        let token = CancellationToken::new();
        r.intent.paths[1] = r.intent.paths[0].clone();
        os.indeterminate.store(true, SeqCst);
        assert_eq!(
            r.ensure(&token, true).await,
            [ProcessCheckFailed, InvalidPath]
        );
        r.intent.paths[1].clear();
        let hints = Mutex::new(Vec::new());
        for _ in 0..2 {
            r.background(&token, |s| hints.lock().unwrap().push(s))
                .await;
        }
        assert_eq!(
            *hints.lock().unwrap(),
            [ProcessCheckFailed.hint(Product::Voice).unwrap()]
        );
        os.indeterminate.store(false, SeqCst);
        let checks = AtomicUsize::new(0);
        r.current = Arc::new(move |_, _| checks.fetch_add(1, SeqCst) < 2);
        assert_eq!(r.ensure(&token, false).await, [Cancelled, NotConfigured]);
        assert!(os.spawns.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn unauthenticated_headers_suppress_spawn_even_on_denial() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for status in [401, 403, 404, 302] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (_dir, _, mut r, os) = setup(&format!("http://{}", listener.local_addr().unwrap()));
            r.intent.paths[0] = "missing.exe".into();
            let server = tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut request = vec![];
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(s.read_u8().await.unwrap());
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with("GET /AVATOR2 "));
                assert!(!request.to_lowercase().contains("authorization"));
                s.write_all(format!("HTTP/1.1 {status} Status\r\nContent-Length: 999\r\nLocation: /other\r\n\r\n").as_bytes()).await.unwrap();
                s
            });
            let out = r.ensure(&CancellationToken::new(), false).await;
            drop(server.await.unwrap());
            assert_eq!(out, [Outcome::InvalidPath, Outcome::AlreadyRunning]);
            assert!(os.spawns.lock().unwrap().is_empty());
        }
    }
    #[derive(Default)]
    struct Script {
        calls: Mutex<Vec<(PathBuf, Stage)>>,
        fault: Mutex<Option<(Stage, Fault)>>,
        alive: AtomicBool,
        reaping: AtomicBool,
        hold: AtomicBool,
        lost: AtomicBool,
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        Spawn,
        Exit,
        Hang,
    }
    struct MockJob(Arc<Script>, Option<Fault>);
    impl ControlProcess for MockJob {
        fn poll(&self) -> io::Result<Option<u32>> {
            Ok(match self.1 {
                Some(Fault::Hang) if self.0.fault.lock().unwrap().is_some() => None,
                Some(Fault::Exit) => Some(8),
                _ => Some(0),
            })
        }
        fn reap(&self) -> io::Result<()> {
            self.0.reaping.store(true, SeqCst);
            let limit = Instant::now() + Duration::from_secs(5);
            while self.0.hold.load(SeqCst) && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.0.alive.store(false, SeqCst);
            if self.0.lost.load(SeqCst) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Ok(())
        }
    }
    impl Fake {
        pub(crate) fn hang_control(&self) {
            *self.script.fault.lock().unwrap() = Some((Stage::WaitBoot, Fault::Hang));
        }
        pub(crate) fn release_control(&self) {
            *self.script.fault.lock().unwrap() = None;
        }
        pub(crate) fn active(&self) -> bool {
            self.script.alive.load(SeqCst)
        }
        pub(crate) fn stages(&self) -> Vec<&'static str> {
            self.script
                .calls
                .lock()
                .unwrap()
                .iter()
                .map(|(_, s)| s.args())
                .collect()
        }
    }
    pub(crate) fn ctl_only(cfg: &mut AppConfig, request: &mut Request) {
        let o = &mut cfg.tts.options;
        o.seika_ctl_path = std::mem::take(&mut o.voiceroid2_path);
        o.assistant_seika_path.clear();
        request.intent = Intent::saved(cfg).unwrap();
    }

    async fn wait_for(f: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(4), async {
            while !f() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    fn enable_voice_settle(request: &mut Request) {
        let delay = SeikaLauncher::default().voice_settle_delay;
        assert_eq!(delay, Duration::from_secs(10));
        Arc::get_mut(&mut request.launcher)
            .unwrap()
            .voice_settle_delay = delay;
    }

    #[tokio::test(start_paused = true)]
    async fn newly_launched_voice_waits_ten_seconds_before_seika() {
        let (_dir, _, mut r, os) = setup("http://127.0.0.1:1");
        enable_voice_settle(&mut r);
        let start = Instant::now();
        let task = tokio::spawn(async move { r.ensure(&CancellationToken::new(), false).await });
        wait_for(|| os.spawns.lock().unwrap().len() == 1).await;
        tokio::time::advance(Duration::from_secs(9)).await;
        assert!(!task.is_finished());
        assert_eq!(os.spawns.lock().unwrap().len(), 1);
        assert_eq!(task.await.unwrap(), [Outcome::Launched; 2]);
        assert!(start.elapsed() >= Duration::from_secs(10));
        assert!(start.elapsed() < Duration::from_secs(11));
        let spawns = os.spawns.lock().unwrap();
        assert!(spawns[0].ends_with("音 声.EXE"));
        assert!(spawns[1].ends_with("Seika.exe"));
    }

    #[tokio::test(start_paused = true)]
    async fn voice_settle_skips_when_running_or_http_already_responded() {
        for responded in [false, true] {
            let (_dir, _, mut r, os) = setup("http://127.0.0.1:1");
            enable_voice_settle(&mut r);
            os.running.store(!responded, SeqCst);
            let start = Instant::now();
            assert_eq!(
                r.ensure(&CancellationToken::new(), responded).await,
                [
                    if responded {
                        Outcome::Launched
                    } else {
                        Outcome::AlreadyRunning
                    },
                    Outcome::AlreadyRunning,
                ]
            );
            assert!(start.elapsed() <= Duration::from_millis(500));
            assert_eq!(os.spawns.lock().unwrap().len(), usize::from(responded));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn voice_settle_stops_on_cancel_shutdown_or_invalidation() {
        for action in ["cancel", "shutdown", "config"] {
            let (dir, _, mut r, os) = setup("http://127.0.0.1:1");
            enable_voice_settle(&mut r);
            std::fs::write(dir.path().join("SeikaCtl.exe"), []).unwrap();
            let current = Arc::new(AtomicBool::new(true));
            let flag = current.clone();
            r.current = Arc::new(move |_, _| flag.load(SeqCst));
            let cancel = CancellationToken::new();
            let token = cancel.clone();
            let launcher = r.launcher.clone();
            let task = tokio::spawn(async move { r.background(&token, |_| panic!()).await });
            wait_for(|| os.spawns.lock().unwrap().len() == 1).await;
            tokio::time::advance(Duration::from_secs(1)).await;
            assert!(!task.is_finished());
            match action {
                "cancel" => cancel.cancel(),
                "shutdown" => launcher.shutdown().await,
                _ => current.store(false, SeqCst),
            }
            tokio::time::timeout(Duration::from_millis(100), task)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(os.spawns.lock().unwrap().len(), 1);
            assert!(os.stages().is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn comment_cutoff_leaves_delayed_gui_and_control_running_in_background() {
        let (dir, cfg, mut r, os) = setup("http://127.0.0.1:1");
        enable_voice_settle(&mut r);
        std::fs::write(dir.path().join("SeikaCtl.exe"), []).unwrap();
        let mut recovery = Recovery {
            request: Some(r.clone().for_comment(None)),
            app_cancel: CancellationToken::new(),
            cancel: CancellationToken::new(),
            started: false,
        };
        let result = recovery
            .synthesize(
                &cfg.tts.options,
                &cfg.credentials.assistant_seika_password,
                Some(0),
                "test",
            )
            .await;
        assert!(recovery.started);
        assert!(result.is_err());
        let started = r.launcher.windows.lock().unwrap()[0].start;
        assert_eq!(started.elapsed(), Duration::from_secs(8));
        assert_eq!(os.spawns.lock().unwrap().len(), 1);
        assert!(os.stages().is_empty());
        assert!(r.launcher.gui_gate.try_lock().is_err());
        recovery.cancel.cancel();
        drop(recovery);
        // Drive the settle timer, then give real loopback I/O and blocking
        // process checks time to finish without advancing their deadlines.
        tokio::time::advance(Duration::from_secs(3)).await;
        tokio::time::resume();
        wait_for(|| os.spawns.lock().unwrap().len() == 2).await;
        wait_for(|| os.stages().len() == 3).await;
        assert!(started.elapsed() >= Duration::from_secs(10));
        assert!(os.spawns.lock().unwrap()[1].ends_with("Seika.exe"));
        assert_eq!(os.stages(), ["waitboot 20", "prodscan", "boothttp"]);
        assert!(r.launcher.control.lock().await.finished.is_some());
        assert!(!os.active());
    }

    #[tokio::test]
    async fn comment_cancelled_after_voice_spawn_leaves_gui_and_control_running() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (dir, cfg, mut r, os) = setup_with_options(
            &format!("http://{}", listener.local_addr().unwrap()),
            |dir, options| {
                let assistant = dir.join("AssistantSeika.exe");
                std::fs::write(&assistant, []).unwrap();
                options.assistant_seika_path = assistant.display().to_string();
            },
        );
        enable_voice_settle(&mut r);
        std::fs::write(dir.path().join("SeikaCtl.exe"), []).unwrap();
        let server = tokio::spawn(async move {
            // Fail the initial synthesis before headers, then leave the probes unanswered.
            let (socket, _) = listener.accept().await.unwrap();
            drop(socket);
            listener
        });
        let mut recovery = Recovery {
            request: Some(r.clone().for_comment(None)),
            app_cancel: CancellationToken::new(),
            cancel: CancellationToken::new(),
            started: false,
        };
        *os.cancel_after_spawn.lock().unwrap() = Some(recovery.cancel.clone());
        let comment = tokio::spawn(async move {
            recovery
                .synthesize(
                    &cfg.tts.options,
                    &cfg.credentials.assistant_seika_password,
                    Some(0),
                    "test",
                )
                .await
        });
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(4), comment)
                .await
                .unwrap()
                .unwrap(),
            Ok(super::super::SpeechOutput::Nothing)
        ));
        let _listener = server.await.unwrap();
        assert_eq!(os.spawns.lock().unwrap().len(), 1);
        let voice_started = r.launcher.gates[Product::Voice as usize]
            .lock()
            .unwrap()
            .unwrap()
            .0;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(9)).await;
        assert_eq!(os.spawns.lock().unwrap().len(), 1);
        assert!(os.stages().is_empty());
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::time::resume();
        wait_for(|| os.spawns.lock().unwrap().len() == 2).await;
        assert!(voice_started.elapsed() >= VOICE_SETTLE_DELAY);
        assert!(os.spawns.lock().unwrap()[1].ends_with("AssistantSeika.exe"));
        wait_for(|| os.stages().len() == 3).await;
        assert_eq!(os.stages(), ["waitboot 20", "prodscan", "boothttp"]);
        let control = tokio::time::timeout(Duration::from_secs(6), r.launcher.control.lock())
            .await
            .unwrap();
        assert!(control.finished.is_some());
        assert!(!os.active());
    }

    #[tokio::test(start_paused = true)]
    async fn comment_waiting_for_background_gui_stops_at_cutoff() {
        let (_dir, cfg, mut r, os) = setup("http://127.0.0.1:1");
        enable_voice_settle(&mut r);
        let app_cancel = CancellationToken::new();
        let owner = r.clone();
        let token = app_cancel.clone();
        let background = tokio::spawn(async move { owner.background(&token, |_| {}).await });
        wait_for(|| os.spawns.lock().unwrap().len() == 1).await;
        assert!(r.launcher.gui_gate.try_lock().is_err());

        let mut recovery = Recovery {
            request: Some(r.clone().for_comment(None)),
            app_cancel: app_cancel.clone(),
            cancel: app_cancel.child_token(),
            started: false,
        };
        let result = recovery
            .synthesize(
                &cfg.tts.options,
                &cfg.credentials.assistant_seika_password,
                Some(0),
                "test",
            )
            .await;
        assert!(recovery.started);
        assert!(result.is_err());
        let started = r.launcher.windows.lock().unwrap()[0].start;
        assert_eq!(started.elapsed(), Duration::from_secs(8));
        assert_eq!(os.spawns.lock().unwrap().len(), 1);
        assert!(!background.is_finished());
        assert!(r.launcher.gui_gate.try_lock().is_err());
        app_cancel.cancel();
        background.await.unwrap();
    }

    #[tokio::test]
    async fn headers_before_each_stage_and_after_boot() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (respond_at, status, count) in [(0, 401, 0), (1, 404, 0), (3, 401, 2), (4, 200, 3)] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (dir, _, r, os) = setup(&format!("http://{}", listener.local_addr().unwrap()));
            std::fs::write(dir.path().join("SeikaCtl.exe"), []).unwrap();
            let server = tokio::spawn(async move {
                for n in 0..=respond_at {
                    let (mut s, _) = listener.accept().await.unwrap();
                    let mut req = vec![];
                    while !req.ends_with(b"\r\n\r\n") {
                        req.push(s.read_u8().await.unwrap());
                    }
                    let req = String::from_utf8(req).unwrap();
                    assert!(req.starts_with("GET /AVATOR2 "));
                    assert!(!req.to_lowercase().contains("authorization"));
                    if n == respond_at {
                        s.write_all(
                            format!("HTTP/1.1 {status} Status\r\nContent-Length: 0\r\n\r\n")
                                .as_bytes(),
                        )
                        .await
                        .unwrap();
                    }
                }
            });
            r.background(&CancellationToken::new(), |_| panic!()).await;
            server.await.unwrap();
            assert_eq!(
                os.stages(),
                &["waitboot 20", "prodscan", "boothttp"][..count]
            );
            assert_eq!(
                os.spawns.lock().unwrap().len(),
                if respond_at == 0 { 1 } else { 2 }
            );
            assert_eq!(
                r.launcher.control.lock().await.finished.is_some(),
                count > 0
            );
        }
    }

    #[tokio::test]
    async fn explicit_precedence_no_fallback_or_gui_aliases() {
        let (dir, mut cfg, mut r, os) = setup("http://127.0.0.1:1");
        let bundled = dir.path().join("SeikaCtl.exe");
        cfg.tts.options.seika_ctl_path = "  ".into();
        r.intent = Intent::saved(&cfg).unwrap();
        assert_eq!(r.resolve_control(), Err(Failure::Missing));
        std::fs::write(&bundled, []).unwrap();
        assert_eq!(
            r.resolve_control().unwrap(),
            bundled.canonicalize().unwrap()
        );
        let alias = dir.path().join("alias.exe");
        std::fs::hard_link(&r.intent.paths[0], &alias).unwrap();
        let folder = dir.path().join("folder.exe");
        std::fs::create_dir(&folder).unwrap();
        let cmd = dir.path().join("command.cmd");
        std::fs::write(&cmd, []).unwrap();
        let token = CancellationToken::new();
        for bad in [
            alias,
            folder,
            cmd,
            PathBuf::from(&r.intent.paths[1]),
            "relative.exe".into(),
            dir.path().join("missing.exe"),
        ] {
            r.intent.paths[2] = bad.display().to_string();
            r.background(&token, |_| panic!()).await;
        }
        assert!(os.stages().is_empty());
        assert!(r.launcher.control.lock().await.finished.is_none());
        let custom = dir.path().join("別 置.ExE");
        std::fs::write(&custom, []).unwrap();
        r.intent.paths[2] = custom.display().to_string();
        *os.script.fault.lock().unwrap() = Some((Stage::WaitBoot, Fault::Exit));
        r.background(&token, |_| panic!()).await;
        assert_eq!(
            os.script.calls.lock().unwrap()[0].0,
            custom.canonicalize().unwrap()
        );
        #[cfg(not(windows))]
        {
            let native = Request::new(Arc::default(), r.intent, |_, _| true);
            native.background(&token, |_| panic!()).await;
            assert!(native.launcher.control.lock().await.finished.is_none());
        }
    }

    #[test]
    fn control_rejects_gui_names_even_without_gui_paths() {
        let (dir, mut cfg, mut r, _) = setup("http://127.0.0.1:1");
        ctl_only(&mut cfg, &mut r);
        for name in ["VoIcErOiDeDiToR.EXE", "assistantseika.ExE"] {
            let path = dir.path().join(name);
            std::fs::write(&path, []).unwrap();
            r.intent.paths[2] = path.display().to_string();
            assert_eq!(r.resolve_control(), Err(Failure::Invalid));
        }
    }

    #[tokio::test]
    async fn reap_failure_warns_even_immediately_after_another_notice() {
        let (_dir, mut cfg, mut r, os) = setup("http://127.0.0.1:1");
        ctl_only(&mut cfg, &mut r);
        let notices = Arc::new(Mutex::new(Vec::new()));
        let messages = notices.clone();
        r = r.with_notice(move |hint| messages.lock().unwrap().push(hint));
        r.warn_control(Stage::WaitBoot, Failure::Missing);
        os.script.lost.store(true, SeqCst);
        r.background(&CancellationToken::new(), |_| panic!()).await;
        assert!(r.launcher.control.lock().await.disabled);
        let messages = notices.lock().unwrap();
        assert_eq!(messages.len(), 2);
        assert!(messages[1].contains("自動制御を停止"));
    }

    #[tokio::test]
    async fn comment_supervisor_reaps_before_unlock_on_shutdown_disable_or_path_change() {
        for action in ["shutdown", "disable", "path"] {
            let (_dir, mut cfg, mut r, os) = setup("http://127.0.0.1:1");
            ctl_only(&mut cfg, &mut r);
            let saved = Arc::new(Mutex::new(cfg));
            let current = saved.clone();
            r.current =
                Arc::new(move |intent, scope| intent.is_current(&current.lock().unwrap(), scope));
            os.hang_control();
            os.script.hold.store(true, SeqCst);
            r.clone()
                .for_comment(None)
                .start_control(&CancellationToken::new());
            wait_for(|| os.active()).await;
            let launcher = r.launcher.clone();
            let shutdown = tokio::spawn(async move {
                if action == "shutdown" {
                    launcher.shutdown().await;
                }
            });
            match action {
                "disable" => saved.lock().unwrap().tts.backend = TtsBackendKind::None,
                "path" => saved
                    .lock()
                    .unwrap()
                    .tts
                    .options
                    .seika_ctl_path
                    .push_str(".new"),
                _ => {}
            }
            wait_for(|| os.script.reaping.load(SeqCst)).await;
            assert!(r.launcher.control.try_lock().is_err());
            assert!(action != "shutdown" || !shutdown.is_finished());
            os.script.hold.store(false, SeqCst);
            shutdown.await.unwrap();
            drop(r.launcher.control.lock().await);
            assert!(!os.active());
            assert_eq!(os.stages(), ["waitboot 20"]);
        }
    }

    #[tokio::test]
    async fn every_stage_stops_on_failure_and_reaps_on_deadline() {
        for (i, stage) in Stage::ALL.into_iter().enumerate() {
            for fault in [Fault::Spawn, Fault::Exit, Fault::Hang] {
                let (_dir, mut cfg, mut r, os) = setup("http://127.0.0.1:1");
                ctl_only(&mut cfg, &mut r);
                *os.script.fault.lock().unwrap() = Some((stage, fault));
                let token = CancellationToken::new();
                let job = tokio::spawn(async move {
                    r.control(&token, Instant::now() + Duration::from_secs(5))
                        .await;
                    r
                });
                if fault == Fault::Hang {
                    wait_for(|| os.stages().len() == i + 1 && os.active()).await;
                    tokio::time::pause();
                    tokio::time::advance(Duration::from_secs(6)).await;
                }
                let r = job.await.unwrap();
                if fault == Fault::Hang {
                    tokio::time::resume();
                }
                assert!(r.launcher.control.lock().await.finished.is_some());
                assert!(!os.active());
                assert_eq!(os.stages().len(), i + 1);
            }
        }
    }

    #[tokio::test]
    async fn global_gate_survives_dropped_waiter_and_cools_from_reap() {
        let (dir, _, mut r, os) = setup("http://127.0.0.1:1");
        std::fs::write(dir.path().join("SeikaCtl.exe"), []).unwrap();
        let clock = Arc::new(Mutex::new(Instant::now()));
        let time = clock.clone();
        Arc::get_mut(&mut r.launcher).unwrap().now = Arc::new(move || *time.lock().unwrap());
        *os.script.fault.lock().unwrap() = Some((Stage::ProdScan, Fault::Hang));
        let owner = r.clone();
        let task = tokio::spawn(async move {
            owner
                .background(&CancellationToken::new(), |_| panic!())
                .await
        });
        wait_for(|| os.stages().len() == 2 && os.active()).await;
        let comment = r.clone().for_comment(None);
        let cancel = CancellationToken::new();
        comment.start_control(&cancel);
        cancel.cancel();
        assert!(os.active());
        os.script.reaping.store(false, SeqCst);
        os.script.hold.store(true, SeqCst);
        task.abort();
        let _ = task.await;
        wait_for(|| os.script.reaping.load(SeqCst)).await;
        r.intent.origin = "http://127.0.0.1:2".into();
        r.intent.paths[2] = dir.path().join("SeikaCtl.exe").display().to_string();
        *clock.lock().unwrap() += COOLDOWN;
        let next = r.clone();
        let pending = tokio::spawn(async move {
            next.background(&CancellationToken::new(), |_| panic!())
                .await
        });
        assert!(r.launcher.control.try_lock().is_err());
        os.script.hold.store(false, SeqCst);
        pending.await.unwrap();
        *clock.lock().unwrap() += Duration::from_millis(29999);
        r.background(&CancellationToken::new(), |_| panic!()).await;
        assert_eq!(os.stages(), ["waitboot 20", "prodscan"]);
        *clock.lock().unwrap() += Duration::from_millis(1);
        *os.script.fault.lock().unwrap() = Some((Stage::ProdScan, Fault::Exit));
        r.background(&CancellationToken::new(), |_| panic!()).await;
        assert_eq!(
            os.stages(),
            ["waitboot 20", "prodscan", "waitboot 20", "prodscan"]
        );
    }

    #[tokio::test]
    async fn invalidation_shutdown_and_unconfirmed_reap() {
        for shutdown in [true, false] {
            let (_dir, mut cfg, mut r, os) = setup("http://127.0.0.1:1");
            ctl_only(&mut cfg, &mut r);
            let current = Arc::new(AtomicBool::new(true));
            let flag = current.clone();
            r.current = Arc::new(move |_, _| flag.load(SeqCst));
            os.hang_control();
            os.script.lost.store(!shutdown, SeqCst);
            let owner = r.clone();
            let task = tokio::spawn(async move {
                owner
                    .background(&CancellationToken::new(), |_| panic!())
                    .await
            });
            wait_for(|| os.active()).await;
            if shutdown {
                r.launcher.shutdown().await;
            } else {
                current.store(false, SeqCst);
            }
            task.await.unwrap();
            assert!(!os.active());
            assert_eq!(r.launcher.control.lock().await.disabled, !shutdown);
            assert_eq!(os.stages(), ["waitboot 20"]);
        }
    }
    #[tokio::test]
    async fn missing_control_shares_notice_budget_and_gui_failure_blocks_control() {
        let (dir, _, mut r, os) = setup("http://127.0.0.1:1");
        let notices = Arc::new(Mutex::new(Vec::new()));
        let messages = notices.clone();
        r = r.with_notice(move |hint| messages.lock().unwrap().push(hint));
        let token = CancellationToken::new();
        r.background(&token, |_| panic!()).await;
        r.clone().for_comment(None).start_control(&token);
        drop(r.launcher.control.lock().await);
        {
            let hints = notices.lock().unwrap();
            assert_eq!(hints.len(), 1);
            assert!(hints[0].contains("手動"));
            assert!(!hints[0].contains("127.0.0.1"));
            assert!(!hints[0].contains(dir.path().to_str().unwrap()));
        }
        std::fs::write(dir.path().join("SeikaCtl.exe"), []).unwrap();
        os.indeterminate.store(true, SeqCst);
        r.background(&token, |_| {}).await;
        assert!(os.stages().is_empty());
        assert!(r.launcher.control.lock().await.finished.is_none());
    }
}
