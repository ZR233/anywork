//! Optional read-only system volumes. The wire and the SSH connection belong to the executor.
mod dav;
#[cfg(test)]
mod tests;

use pl_remote_helper::{
    Executor,
    process::{spawn_background_command, wrap_parent_bound_command},
};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{process::Command, time::timeout};
use tokio_util::sync::CancellationToken;

pub fn component(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && !s.contains(['\\', '/', '\0'])
        && !s.chars().any(char::is_control)
        && (!cfg!(windows)
            || (!s.contains([':', '<', '>', '"', '|', '?', '*'])
                && !s.ends_with([' ', '.'])
                && !matches!(
                    s.split('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_uppercase()
                        .as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                )))
}

fn command(bin: &Path, server: &dav::Server) -> Command {
    let mut cmd = Command::new(bin);
    cmd.env_clear();
    for var in [
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "XDG_RUNTIME_DIR",
        "LANG",
    ] {
        if let Some(value) = std::env::var_os(var) {
            cmd.env(var, value);
        }
    }
    #[cfg(unix)]
    cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    cmd.env("RCLONE_CONFIG_AW_TYPE", "webdav")
        .env("RCLONE_CONFIG_AW_URL", &server.url)
        .env("RCLONE_CONFIG_AW_VENDOR", "other")
        .env("RCLONE_CONFIG_AW_BEARER_TOKEN", &server.token)
        .args([
            "--config",
            "",
            "--retries",
            "1",
            "--low-level-retries",
            "1",
            "--timeout",
            "10s",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

use anyhow::{Context, Result, ensure};
use pl_remote_helper::{ExecutorId, TargetPath};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
use tokio_util::task::TaskTracker;

pub type Authority = Arc<dyn Fn() -> bool + Send + Sync>;
type Key = (ExecutorId, String);
type Owners = Arc<Mutex<HashMap<String, Authority>>>;

#[derive(Clone, Debug)]
enum State {
    Starting,
    Ready(PathBuf),
    Failed(&'static str),
}
struct Volume {
    stop: CancellationToken,
    owners: Owners,
    state: watch::Receiver<State>,
    path: PathBuf,
}
impl Drop for Volume {
    fn drop(&mut self) {
        self.stop.cancel()
    }
}

#[derive(Clone, Default)]
pub struct Mounts {
    entries: Arc<Mutex<HashMap<Key, Volume>>>,
    closing: CancellationToken,
    tasks: TaskTracker,
}

fn live(owners: &Owners) -> bool {
    let mut owners = owners.lock().unwrap();
    owners.retain(|_, check| check());
    !owners.is_empty()
}

impl Mounts {
    pub fn stop_all(&self) {
        self.entries.lock().unwrap().clear()
    }
    pub fn close(&self) {
        self.closing.cancel();
        self.stop_all();
        self.tasks.close();
    }
    pub async fn drained(&self) {
        self.tasks.wait().await
    }
    pub fn unmount(&self, executor: &Executor, root: &TargetPath) {
        self.entries
            .lock()
            .unwrap()
            .remove(&(executor.id(), root.as_str().into()));
    }
    pub fn mounted(&self, executor: &Executor, root: &TargetPath) -> Option<PathBuf> {
        let entries = self.entries.lock().unwrap();
        let v = entries.get(&(executor.id(), root.as_str().into()))?;
        match &*v.state.borrow() {
            State::Ready(path) if !v.stop.is_cancelled() && live(&v.owners) => Some(path.clone()),
            _ => None,
        }
    }
    /// The caller qualifies a complete, non-confined root on the original connection.
    /// Concurrent callers share one attempt. A later request can retry a failed mount.
    pub async fn mount(
        &self,
        executor: Executor,
        root: TargetPath,
        owner: String,
        authorized: Authority,
    ) -> Result<PathBuf> {
        ensure!(
            !executor.is_local() && !executor.is_closed() && authorized(),
            "Workspace unavailable"
        );
        let key = (executor.id(), root.as_str().to_string());
        let (mut state, stop) = {
            let mut entries = self.entries.lock().unwrap();
            ensure!(!self.closing.is_cancelled(), "Closing");
            // Existing waiters own their receiver, so retiring a failed attempt cannot
            // redirect them to the next attempt or erase their failure reason.
            entries
                .retain(|_, v| !matches!(*v.state.borrow(), State::Failed(_)) && live(&v.owners));
            if !entries.contains_key(&key) {
                ensure!(
                    entries.values().filter(|v| !v.stop.is_cancelled()).count() < 4,
                    "Network drive limit reached"
                );
                let stop = self.closing.child_token();
                let owners: Owners = Default::default();
                owners
                    .lock()
                    .unwrap()
                    .insert(owner.clone(), authorized.clone());
                let path = reserve(&entries)?;
                let (publish, state) = watch::channel(State::Starting);
                entries.insert(
                    key.clone(),
                    Volume {
                        stop: stop.clone(),
                        owners: owners.clone(),
                        state,
                        path: path.clone(),
                    },
                );
                self.tasks.spawn(async move {
                    #[cfg(unix)]
                    if let Err(error) = tokio::fs::DirBuilder::new().mode(0o700).create(&path).await
                    {
                        tracing::warn!(%error, "Cannot create mount directory");
                        stop.cancel();
                        publish.send_replace(State::Failed("Cannot create mount directory"));
                        return;
                    }
                    let access: Authority = Arc::new(move || live(&owners));
                    let result = run(&executor, root, &path, access, &stop, &publish).await;
                    stop.cancel();
                    publish.send_replace(State::Failed(
                        result.err().unwrap_or("Network drive disconnected"),
                    ));
                    #[cfg(unix)]
                    let _ = tokio::fs::remove_dir(&path).await;
                });
            }
            let v = &entries[&key];
            v.owners.lock().unwrap().insert(owner, authorized.clone());
            (v.state.clone(), v.stop.clone())
        };
        let result = state
            .wait_for(|v| !matches!(v, State::Starting))
            .await
            .context("Mount closed")?
            .clone();
        ensure!(authorized(), "Workspace expired");
        match result {
            State::Ready(path) if !stop.is_cancelled() => Ok(path),
            State::Failed(reason) => anyhow::bail!(reason),
            _ => anyhow::bail!("Mount retired"),
        }
    }
}

#[cfg(windows)]
fn reserve(entries: &HashMap<Key, Volume>) -> Result<PathBuf> {
    // SAFETY: no parameters or pointers; zero indicates a failed system query.
    let used = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    ensure!(used != 0, "Cannot enumerate drives");
    (b'R'..=b'Z')
        .rev()
        .filter(|letter| used & (1u32 << (letter - b'A')) == 0)
        .map(|letter| PathBuf::from(format!("{}:\\", char::from(letter))))
        .find(|path| entries.values().all(|v| v.path != *path))
        .context("No available drive letter")
}

#[cfg(unix)]
fn reserve(entries: &HashMap<Key, Volume>) -> Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("anywork-{}", uuid::Uuid::new_v4()));
    ensure!(
        entries.values().all(|v| v.path != path),
        "Mount point in use"
    );
    Ok(path)
}

#[cfg(windows)]
fn ready(path: &Path, label: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let root: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut buffer = [0u16; 261];
    // SAFETY: root is a live NUL-terminated drive root, and the binding supplies
    // the size of the exclusive output slice to GetVolumeInformationW.
    let result = unsafe {
        windows::Win32::Storage::FileSystem::GetVolumeInformationW(
            windows::core::PCWSTR(root.as_ptr()),
            Some(&mut buffer),
            None,
            None,
            None,
            None,
        )
    };
    result.is_ok()
        && buffer
            .into_iter()
            .take_while(|x| *x != 0)
            .eq(label.encode_utf16())
}

#[cfg(unix)]
fn ready(path: &Path, _: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    path.metadata()
        .ok()
        .zip(path.parent().and_then(|p| p.metadata().ok()))
        .is_some_and(|(mount, parent)| mount.dev() != parent.dev())
}

pub fn bundled_binary() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("No bundle directory")?;
    #[cfg(target_os = "macos")]
    let dir = dir
        .parent()
        .context("No Contents directory")?
        .join("Resources");
    Ok(dir.join("data").join("rclone").join(if cfg!(windows) {
        "rclone.exe"
    } else {
        "rclone"
    }))
}

async fn run(
    executor: &Executor,
    root: TargetPath,
    path: &Path,
    access: Authority,
    stop: &CancellationToken,
    publish: &watch::Sender<State>,
) -> Result<(), &'static str> {
    let bin = bundled_binary().map_err(|_| "Missing Rclone")?;
    if !bin.is_file() {
        return Err("Missing Rclone");
    }
    let server = dav::Server::start(executor.clone(), root, stop.child_token(), access.clone())
        .await
        .map_err(|_| "Private file service unavailable")?;
    let label = format!(
        "Anywork-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    let mut cmd = command(&bin, &server);
    cmd.args(["mount", "aw:"]);
    #[cfg(windows)]
    cmd.arg(path.to_string_lossy().trim_end_matches('\\'))
        .arg("--network-mode");
    #[cfg(unix)]
    cmd.arg(path);
    cmd.args([
        "--volname",
        &label,
        "--read-only",
        "--dir-cache-time",
        "5s",
        "--poll-interval",
        "0",
        "--vfs-cache-mode",
        "off",
        "--file-perms",
        "0400",
        "--dir-perms",
        "0500",
        "--buffer-size",
        "2M",
        "--vfs-read-chunk-size",
        "1M",
        "--vfs-read-chunk-size-limit",
        "8M",
    ]);
    if stop.is_cancelled() || !access() {
        return Ok(());
    }
    let mut child = spawn_background_command(&mut wrap_parent_bound_command(cmd))
        .map_err(|_| "Cannot start Rclone")?;
    let watch_mount = async {
        timeout(Duration::from_secs(15), async {
            loop {
                let p = path.to_owned();
                let l = label.clone();
                if tokio::task::spawn_blocking(move || ready(&p, &l))
                    .await
                    .unwrap_or(false)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        })
        .await
        .map_err(|_| "Mount timeout")?;
        if access() && !stop.is_cancelled() {
            publish.send_replace(State::Ready(path.to_owned()));
        }
        std::future::pending::<Result<(), &'static str>>().await
    };
    let revoked = async {
        while access() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    let result = tokio::select! {
        biased;
        _=child.process.wait()=>return Err("Rclone stopped. Check WinFsp or FUSE"),
        _=stop.cancelled()=>Ok(()),
        _=executor.closed()=>Ok(()),
        _=revoked=>Ok(()),
        result=watch_mount=>result,
    };
    stop.cancel();
    #[cfg(unix)]
    {
        let _ = child.process.signal(libc::SIGTERM);
        if matches!(
            timeout(Duration::from_secs(1), child.process.wait()).await,
            Ok(Ok(_))
        ) {
            return result;
        }
    }
    if child.process.start_kill().is_err() {
        tracing::warn!("Rclone stop request failed")
    }
    if child.process.wait().await.is_err() {
        tracing::warn!("Rclone exit unconfirmed")
    }
    result
}
