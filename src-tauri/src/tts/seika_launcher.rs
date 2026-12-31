//! Saved, local-only launch settings. Process operations never run on the worker thread.
use super::seika;
use crate::config::{
    AppConfig, MascotId, TtsBackendKind, TtsBackendKind::AssistantSeika, TtsOptions,
};
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{sleep_until, timeout_at, Instant};
use tokio_util::sync::CancellationToken;

const COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Clone, PartialEq)]
pub(crate) struct Intent {
    paths: [String; 2],
    origin: String,
    user: Option<String>,
}

impl Intent {
    pub(crate) fn saved(cfg: &AppConfig) -> Option<Self> {
        let o = &cfg.tts.options;
        let paths = [
            o.voiceroid2_path.trim().to_owned(),
            o.assistant_seika_path.trim().to_owned(),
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
            .zip([&o.voiceroid2_path, &o.assistant_seika_path])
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
    #[cfg(any(windows, test))]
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
        Ok(exe)
    }
    fn running(&self, product: Product, path: &Path, exe: &Path) -> io::Result<bool>;
    fn spawn(&self, command: &mut Command) -> io::Result<()> {
        command.spawn().map(drop)
    }
}

struct Native;
impl Processes for Native {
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

type Gate = Mutex<Option<(Instant, bool)>>;

struct RecoveryWindow {
    intent: Intent,
    start: Instant,
    completed: bool,
}

pub(crate) struct SeikaLauncher {
    os: Arc<dyn Processes>,
    gates: [Gate; 2],
    notices: Mutex<[Option<Instant>; 2]>,
    windows: Mutex<Vec<RecoveryWindow>>,
    now: Arc<dyn Fn() -> Instant + Send + Sync>,
}
impl Default for SeikaLauncher {
    fn default() -> Self {
        Self {
            os: Arc::new(Native),
            gates: Default::default(),
            notices: Default::default(),
            windows: Default::default(),
            now: Arc::new(Instant::now),
        }
    }
}

impl SeikaLauncher {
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
        }
    }
    pub(super) fn for_comment(mut self, character: Option<MascotId>) -> Self {
        self.scope = LaunchScope::Comment(character);
        self
    }
    fn valid(&self, cancel: &CancellationToken) -> bool {
        !cancel.is_cancelled() && (self.current)(&self.intent, self.scope) && !cancel.is_cancelled()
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

    async fn ensure(&self, cancel: &CancellationToken, responded: bool) -> [Outcome; 2] {
        if !self.launcher.os.supported() {
            return [Outcome::Unsupported; 2];
        }
        let mut out = [Outcome::NotConfigured; 2];
        let mut previous = None;
        let guard = cancel.child_token();
        let _drop = guard.clone().drop_guard();
        for p in Product::ALL {
            let i = p as usize;
            if self.intent.paths[i].is_empty() {
                continue;
            }
            if !self.valid(&guard) {
                break;
            }
            let reachable =
                p == Product::Seika && (responded || seika::reachable(&self.intent.origin).await);
            let request = self.clone();
            let token = guard.clone();
            (out[i], previous) =
                tokio::task::spawn_blocking(move || request.start(p, &token, reachable, previous))
                    .await
                    .unwrap_or((Outcome::ProcessCheckFailed, None));
        }
        out
    }

    pub(crate) async fn background(&self, cancel: &CancellationToken, notify: impl Fn(String)) {
        let outcomes = tokio::select! {
            _ = cancel.cancelled() => return,
            result = self.ensure(cancel, false) => result,
        };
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
    }
}

/// A single FIFO worker uses this window. Dropping an interrupted future leaves
/// the original start time intact for the next job.
pub(super) struct Recovery {
    pub request: Option<Request>,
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
            let results = request.ensure(&self.cancel, responded).await;
            for (p, out) in Product::ALL.into_iter().zip(results) {
                if let Some(s) = out.hint(p) {
                    hint.push_str(&s);
                }
            }
            if !results.into_iter().any(Outcome::viable) {
                return Err(code);
            }
            while Instant::now() < cutoff {
                if !request.valid(&self.cancel) {
                    return Err(code);
                }
                let deadline = cutoff.min(Instant::now() + Duration::from_millis(750));
                match timeout_at(deadline, seika::ready(opt, password, cid)).await {
                    Ok(Ok(true)) => break,
                    Ok(Err(e)) if !matches!(e, "unavailable" | "timeout") => return Err(e),
                    _ => sleep_until(cutoff.min(Instant::now() + Duration::from_millis(250))).await,
                }
            }
            if !request.valid(&self.cancel) || Instant::now() >= end {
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
        pub spawns: Mutex<Vec<PathBuf>>,
        pub checks: AtomicUsize,
        indeterminate: AtomicBool,
        fail: AtomicBool,
        running: AtomicBool,
    }
    impl Processes for Fake {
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
            if self.fail.load(SeqCst) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        }
    }

    pub(crate) fn setup(url: &str) -> (tempfile::TempDir, AppConfig, Request, Arc<Fake>) {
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
        let os = Arc::new(Fake::default());
        let launcher = SeikaLauncher {
            os: os.clone(),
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
}
