//! Windows でローカルの VOICEVOX エンジンを起動し、子プロセスを所有する。

use std::process::Child;
use std::sync::Mutex;

#[cfg(any(windows, test))]
use std::{
    fs, io,
    path::{Path, PathBuf},
};
#[cfg(windows)]
use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    time::Duration,
};

#[cfg(any(windows, test))]
const ENGINE_PORT: u16 = 50021;

#[derive(Default)]
pub struct VoicevoxLauncher {
    #[cfg(windows)]
    launch: tokio::sync::Mutex<()>,
    process: Mutex<ProcessState>,
}

#[derive(Default)]
struct ProcessState {
    stopped: bool,
    child: Option<ManagedChild>,
}

struct ManagedChild {
    process: Child,
    #[cfg(any(windows, test))]
    port: u16,
}

#[cfg(any(windows, test))]
impl ProcessState {
    fn ensure_child(
        &mut self,
        port: u16,
        listening: bool,
        spawn: impl FnOnce() -> io::Result<Option<Child>>,
    ) -> io::Result<bool> {
        if self.stopped {
            return Ok(false);
        }
        let reuse = self.reuse_child(port)?;
        if listening {
            return Ok(false);
        }
        if !reuse {
            self.child = spawn()?.map(|process| ManagedChild { process, port });
        }
        Ok(self.child.is_some())
    }

    fn reuse_child(&mut self, port: u16) -> io::Result<bool> {
        if let Some(child) = &mut self.child {
            if child.process.try_wait()?.is_none() {
                if child.port == port {
                    return Ok(true);
                }
                if let Err(error) = child.process.kill() {
                    // The child may have exited between try_wait and kill.
                    if child.process.try_wait()?.is_none() {
                        return Err(error);
                    }
                }
                child.process.wait()?;
            }
            self.child = None;
        }
        Ok(false)
    }
}

impl VoicevoxLauncher {
    pub fn is_loopback_url(url: &str) -> bool {
        LoopbackEndpoint::parse(url).is_some()
    }

    #[cfg(windows)]
    pub async fn ensure_running(&self, url: &str) {
        let Some(endpoint) = LoopbackEndpoint::parse(url) else {
            return;
        };
        let _launch = self.launch.lock().await;
        let listening = endpoint.is_listening().await;
        match self.ensure_child(endpoint, listening) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                tracing::warn!("VOICEVOX エンジンの状態を更新できませんでした: {error}");
                return;
            }
        }

        let ready = async {
            while !endpoint.is_listening().await && self.child_is_running() {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(20), ready).await;
    }

    #[cfg(not(windows))]
    pub async fn ensure_running(&self, _url: &str) {}

    #[cfg(windows)]
    fn ensure_child(&self, endpoint: LoopbackEndpoint, listening: bool) -> io::Result<bool> {
        let engine_path = (!listening).then(find_voicevox_engine).flatten();
        // 終了処理と競合しても、起動と Child の登録は同じロック内で行う。
        let mut process = self.process.lock().unwrap_or_else(|e| e.into_inner());
        process.ensure_child(endpoint.port, listening, || {
            let Some(engine_path) = engine_path else {
                return Ok(None);
            };
            let mut command = Command::new(&engine_path);
            command
                .current_dir(engine_path.parent().expect("engine path has a parent"))
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(port) = endpoint.non_default_port() {
                command.arg("--port").arg(port.to_string());
            }
            command.spawn().map(Some)
        })
    }

    #[cfg(windows)]
    fn child_is_running(&self) -> bool {
        let mut process = self.process.lock().unwrap_or_else(|e| e.into_inner());
        process
            .child
            .as_mut()
            .is_some_and(|child| matches!(child.process.try_wait(), Ok(None)))
    }

    pub fn stop(&self) {
        let child = {
            let mut process = self.process.lock().unwrap_or_else(|e| e.into_inner());
            process.stopped = true;
            process.child.take()
        };
        if let Some(mut child) = child {
            let _ = child.process.kill();
            if let Err(error) = child.process.wait() {
                tracing::warn!("VOICEVOX エンジンの終了を確認できませんでした: {error}");
            }
        }
    }
}

impl Drop for VoicevoxLauncher {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LoopbackEndpoint {
    host: &'static str,
    port: u16,
}

impl LoopbackEndpoint {
    fn parse(url: &str) -> Option<Self> {
        let authority = url.trim().trim_end_matches('/').strip_prefix("http://")?;
        for host in ["127.0.0.1", "localhost", "[::1]"] {
            let Some(suffix) = authority.strip_prefix(host) else {
                continue;
            };
            let port = if suffix.is_empty() {
                80
            } else {
                let digits = suffix.strip_prefix(':')?;
                if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                digits.parse::<u16>().ok().filter(|&port| port != 0)?
            };
            return Some(Self { host, port });
        }
        None
    }

    #[cfg(any(windows, test))]
    fn non_default_port(self) -> Option<u16> {
        (self.port != ENGINE_PORT).then_some(self.port)
    }

    #[cfg(windows)]
    async fn is_listening(self) -> bool {
        let ipv4 = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let ipv6 = SocketAddr::from((Ipv6Addr::LOCALHOST, self.port));
        // 既存のエンジンは起動途中や HTTP エラー応答中でもポートを使用している。
        let connect = |address| async move {
            tokio::time::timeout(
                Duration::from_millis(500),
                tokio::net::TcpStream::connect(address),
            )
            .await
            .is_ok_and(|result| result.is_ok())
        };
        match self.host {
            "localhost" => {
                let (v4, v6) = tokio::join!(connect(ipv4), connect(ipv6));
                v4 || v6
            }
            "[::1]" => connect(ipv6).await,
            _ => connect(ipv4).await,
        }
    }
}

#[cfg(windows)]
fn find_voicevox_engine() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let user_profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    find_voicevox_engine_in_roots(
        exe.as_deref().and_then(Path::parent),
        local_app_data.as_deref().filter(|path| path.is_absolute()),
        user_profile.as_deref().filter(|path| path.is_absolute()),
    )
}

#[cfg(any(windows, test))]
fn find_voicevox_engine_in_roots(
    exe_dir: Option<&Path>,
    local_app_data: Option<&Path>,
    user_profile: Option<&Path>,
) -> Option<PathBuf> {
    const ENGINE: &str = "vv-engine/run.exe";
    if let Some(voice) = exe_dir.map(|dir| dir.join("voice")) {
        for relative in [ENGINE, "VOICEVOX/vv-engine/run.exe", "run.exe"] {
            let path = voice.join(relative);
            if is_safe_engine(&path) {
                return Some(path);
            }
        }
        for dir in sorted_entries(&voice) {
            for relative in [ENGINE, "run.exe"] {
                let path = dir.join(relative);
                if is_safe_engine(&path) {
                    return Some(path);
                }
            }
        }
    }
    if let Some(root) = local_app_data {
        let installed = root.join("Programs/VOICEVOX").join(ENGINE);
        if is_safe_engine(&installed) {
            return Some(installed);
        }
        for dir in sorted_entries(&root.join("Microsoft/WinGet/Packages")) {
            if dir.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("voicevox")
            }) {
                for path in [dir.join("VOICEVOX").join(ENGINE), dir.join(ENGINE)] {
                    if is_safe_engine(&path) {
                        return Some(path);
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    for root in [
        r"C:\Program Files\VOICEVOX",
        r"C:\Program Files (x86)\VOICEVOX",
        r"D:\VOICEVOX",
        r"D:\program\VOICEVOX",
    ] {
        let path = Path::new(root).join(ENGINE);
        if is_safe_engine(&path) {
            return Some(path);
        }
    }
    user_profile
        .map(|root| root.join("VOICEVOX").join(ENGINE))
        .filter(|path| is_safe_engine(path))
}

#[cfg(any(windows, test))]
fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    if !is_safe_directory(dir) {
        return Vec::new();
    }
    let mut paths: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

#[cfg(any(windows, test))]
fn is_safe_engine(path: &Path) -> bool {
    path.parent().is_some_and(is_safe_directory)
        && safe_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

#[cfg(any(windows, test))]
fn is_safe_directory(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return false;
    }
    let ancestors: Vec<_> = path.ancestors().collect();
    ancestors
        .into_iter()
        .rev()
        .all(|dir| safe_metadata(dir).is_ok_and(|metadata| metadata.is_dir()))
}

#[cfg(any(windows, test))]
fn safe_metadata(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    if metadata.file_type().is_symlink() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_engine(root: &Path, relative: &str) -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"stub").unwrap();
        path
    }

    #[test]
    fn bundled_engine_precedes_standard_and_winget_installs() {
        let root = tempfile::tempdir().unwrap();
        let exe_dir = root.path().join("app");
        let app_data = root.path().join("LocalAppData");
        let find = || find_voicevox_engine_in_roots(Some(&exe_dir), Some(&app_data), None);
        let winget = stub_engine(
            &app_data,
            "Microsoft/WinGet/Packages/HiroshibaKazuyuki.VOICEVOX_source/VOICEVOX/vv-engine/run.exe",
        );
        assert_eq!(find(), Some(winget));
        let standard = stub_engine(&app_data, "Programs/VOICEVOX/vv-engine/run.exe");
        assert_eq!(find(), Some(standard));
        let nested = stub_engine(&exe_dir, "voice/VOICEVOX-custom/run.exe");
        assert_eq!(find(), Some(nested));
        let bundled = stub_engine(&exe_dir, "voice/vv-engine/run.exe");
        assert_eq!(find(), Some(bundled));
    }

    #[test]
    fn validates_loopback_urls_and_extracts_non_default_ports() {
        for (url, port) in [
            ("http://127.0.0.1:50021", None),
            ("http://localhost:50022/", Some(50022)),
            ("http://[::1]:50022", Some(50022)),
            ("http://localhost", Some(80)),
        ] {
            assert_eq!(
                LoopbackEndpoint::parse(url).unwrap().non_default_port(),
                port
            );
        }
        for url in [
            "http://192.168.1.50:50021",
            "http://127.0.0.2:50021",
            "http://localhost.example.com:50021",
            "http://127.0.0.1@localhost:50021",
            "https://localhost:50021",
            "http://localhost:0",
            "http://localhost:65536",
            "http://localhost:50021/path",
            "http://localhost:50021?query",
        ] {
            assert_eq!(LoopbackEndpoint::parse(url), None, "{url}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_bundled_symlinks() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let target = stub_engine(root.path(), "outside/vv-engine/run.exe");
        let exe_dir = root.path().join("app");
        fs::create_dir(&exe_dir).unwrap();
        let voice = exe_dir.join("voice");
        let find = || find_voicevox_engine_in_roots(Some(&exe_dir), None, None);

        symlink(root.path().join("outside"), &voice).unwrap();
        assert_eq!(find(), None);
        fs::remove_file(&voice).unwrap();

        fs::create_dir(&voice).unwrap();
        symlink(target.parent().unwrap(), voice.join("vv-engine")).unwrap();
        assert_eq!(find(), None);
        fs::remove_file(voice.join("vv-engine")).unwrap();

        fs::create_dir(voice.join("vv-engine")).unwrap();
        symlink(target, voice.join("vv-engine/run.exe")).unwrap();
        assert_eq!(find(), None);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_standard_install() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        stub_engine(root.path(), "outside/vv-engine/run.exe");
        let app_data = root.path().join("LocalAppData");
        fs::create_dir_all(app_data.join("Programs")).unwrap();
        symlink(
            root.path().join("outside"),
            app_data.join("Programs/VOICEVOX"),
        )
        .unwrap();

        assert_eq!(
            find_voicevox_engine_in_roots(None, Some(&app_data), None),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn replaces_live_child_when_port_changes() {
        let launcher = VoicevoxLauncher::default();
        let mut state = launcher.process.lock().unwrap();
        let spawn = || {
            std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .map(Some)
        };
        assert!(state.ensure_child(50021, false, spawn).unwrap());
        assert!(state
            .ensure_child(50021, false, || panic!("child should be reused"))
            .unwrap());

        assert!(state.ensure_child(50022, false, spawn).unwrap());
        let child = state.child.as_mut().unwrap();
        assert_eq!(child.port, 50022);
        assert!(child.process.try_wait().unwrap().is_none());

        assert!(!state
            .ensure_child(50023, true, || panic!("port is already in use"))
            .unwrap());
        assert!(state.child.is_none());
    }
}
