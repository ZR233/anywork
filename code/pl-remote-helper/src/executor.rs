use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{Command, PartialOutput};

static NEXT_EXECUTOR: AtomicU64 = AtomicU64::new(1);

/// Process-local identity. A replacement connection always has a different identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExecutorId(u64);

impl std::fmt::Display for ExecutorId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Non-sensitive facts about the machine which interprets commands and paths.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TargetInfo {
    pub os: String,
    /// Architecture of the target executor as reported by its Rust build.
    pub arch: String,
    pub home: Option<String>,
    pub initial_directory: String,
    pub shell: Option<String>,
}

/// The amount known about a failed launch; transport loss is never a spawn rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartKnowledge {
    NotStarted,
    Started,
    Unknown,
}

#[derive(Debug, thiserror::Error)]
#[error("{knowledge:?}: {cause}")]
pub struct SpawnError {
    pub knowledge: StartKnowledge,
    #[source]
    pub cause: ExecutionError,
}

/// Failures retain their original source and do not replace an observed process exit.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ExecutionError {
    #[error("invalid command: {0}")]
    InvalidInput(String),
    #[error("{operation}: {source}")]
    Io {
        operation: &'static str,
        #[source]
        source: Arc<std::io::Error>,
    },
    #[error("HTTP request: {0}")]
    Http(#[source] Arc<reqwest::Error>),
    #[error(transparent)]
    TargetIo(#[from] TargetIoError),
    #[error("executor disconnected: {0}")]
    Disconnected(String),
    #[error("executor protocol: {0}")]
    Protocol(String),
    #[error("executor wire version mismatch: expected {expected}, received {actual}")]
    ProtocolMismatch { expected: u32, actual: u32 },
    #[error("execution cancelled")]
    Cancelled,
    #[error("output collection failed: {cause}")]
    CollectFailed {
        partial: Box<PartialOutput>,
        #[source]
        cause: Box<ExecutionError>,
    },
}

/// Target OS codes are diagnostic facts; the desktop must not reinterpret them
/// through its own `from_raw_os_error` (notably Windows hosts of Linux targets).
#[derive(Debug, Clone, thiserror::Error, serde::Serialize, serde::Deserialize)]
#[error("{operation}: target IO ({kind:?}, os={raw_os_error:?})")]
pub struct TargetIoError {
    pub operation: String,
    pub kind: IoErrorKind,
    pub raw_os_error: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IoErrorKind {
    NotFound,
    PermissionDenied,
    AlreadyExists,
    InvalidInput,
    InvalidData,
    Interrupted,
    Unsupported,
    UnexpectedEof,
    BrokenPipe,
    TimedOut,
    WriteZero,
    WouldBlock,
    NotADirectory,
    IsADirectory,
    DirectoryNotEmpty,
    Other,
}
impl From<std::io::ErrorKind> for IoErrorKind {
    fn from(kind: std::io::ErrorKind) -> Self {
        use std::io::ErrorKind as Io;
        match kind {
            Io::NotFound => Self::NotFound,
            Io::PermissionDenied => Self::PermissionDenied,
            Io::AlreadyExists => Self::AlreadyExists,
            Io::InvalidInput => Self::InvalidInput,
            Io::InvalidData => Self::InvalidData,
            Io::Interrupted => Self::Interrupted,
            Io::Unsupported => Self::Unsupported,
            Io::UnexpectedEof => Self::UnexpectedEof,
            Io::BrokenPipe => Self::BrokenPipe,
            Io::TimedOut => Self::TimedOut,
            Io::WriteZero => Self::WriteZero,
            Io::WouldBlock => Self::WouldBlock,
            Io::NotADirectory => Self::NotADirectory,
            Io::IsADirectory => Self::IsADirectory,
            Io::DirectoryNotEmpty => Self::DirectoryNotEmpty,
            _ => Self::Other,
        }
    }
}

impl ExecutionError {
    pub(crate) fn io(operation: &'static str, source: std::io::Error) -> Self {
        Self::Io {
            operation,
            source: Arc::new(source),
        }
    }
}

pub(crate) enum ExecutorBackend {
    Local,
    Remote(crate::remote::RemoteConnection),
}

pub(crate) struct ExecutorInner {
    pub transfer_slots: Arc<tokio::sync::Semaphore>,
    pub id: ExecutorId,
    pub info: TargetInfo,
    pub tasks: TaskTracker,
    pub closing: CancellationToken,
    pub backend: ExecutorBackend,
    pub helper_build: Option<String>,
    pub environment: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
}

impl Drop for ExecutorInner {
    fn drop(&mut self) {
        self.closing.cancel();
        self.tasks.close();
    }
}

/// An execution machine, independent of any workspace's default directory.
#[derive(Clone)]
pub struct Executor {
    pub(crate) inner: Arc<ExecutorInner>,
}

impl std::fmt::Debug for Executor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Executor")
            .field("id", &self.id())
            .field("target", self.target_info())
            .finish()
    }
}

impl Executor {
    /// Binds permanently to one foreground server over an already authenticated transport.
    pub async fn remote<T>(io: T) -> Result<Self, ExecutionError>
    where
        T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (connection, hello) = crate::remote::RemoteConnection::connect(io).await?;
        Ok(Self {
            inner: Arc::new(ExecutorInner {
                transfer_slots: Arc::new(tokio::sync::Semaphore::new(4)),
                id: ExecutorId(NEXT_EXECUTOR.fetch_add(1, Ordering::Relaxed)),
                info: hello.target,
                tasks: connection.tasks.clone(),
                closing: connection.closing.clone(),
                backend: ExecutorBackend::Remote(connection),
                helper_build: Some(hello.build),
                environment: Default::default(),
            }),
        })
    }
    /// Freezes the local initial directory; later process-wide cwd changes have no effect.
    pub fn local() -> Result<Self, ExecutionError> {
        let directory = std::env::current_dir()
            .map_err(|error| ExecutionError::io("initial directory", error))?;
        let initial_directory = directory
            .into_os_string()
            .into_string()
            .map_err(|_| ExecutionError::InvalidInput("initial directory is not UTF-8".into()))?;
        Ok(Self {
            inner: Arc::new(ExecutorInner {
                transfer_slots: Arc::new(tokio::sync::Semaphore::new(4)),
                backend: ExecutorBackend::Local,
                id: ExecutorId(NEXT_EXECUTOR.fetch_add(1, Ordering::Relaxed)),
                info: TargetInfo {
                    os: std::env::consts::OS.into(),
                    arch: std::env::consts::ARCH.into(),
                    initial_directory,
                    home: std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok(),
                    shell: command_shell(),
                },
                tasks: TaskTracker::new(),
                closing: CancellationToken::new(),
                helper_build: None,
                environment: std::env::vars_os().collect(),
            }),
        })
    }

    pub fn id(&self) -> ExecutorId {
        self.inner.id
    }
    /// Whether a validated path may also be used as a native desktop file locator.
    pub fn is_local(&self) -> bool {
        matches!(self.inner.backend, ExecutorBackend::Local)
    }
    pub fn target_info(&self) -> &TargetInfo {
        &self.inner.info
    }
    pub fn command(&self, program: impl Into<String>) -> Command {
        Command::new(self.clone(), program.into())
    }

    pub fn helper_build(&self) -> Option<&str> {
        self.inner.helper_build.as_deref()
    }
    pub async fn closed(&self) {
        self.inner.closing.cancelled().await;
    }

    /// Observes this executor's closing signal without retaining the connection.
    pub fn closing_signal(&self) -> CancellationToken {
        self.inner.closing.child_token()
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closing.is_cancelled()
    }

    /// Ends this concrete execution connection. It can never be reopened.
    pub async fn close(&self) -> Result<(), ExecutionError> {
        self.inner.closing.cancel();
        self.inner.tasks.close();
        tokio::time::timeout(std::time::Duration::from_secs(2), self.inner.tasks.wait())
            .await
            .map_err(|_| {
                ExecutionError::Disconnected(
                    "executor cleanup unconfirmed after two seconds".into(),
                )
            })
    }
}

// The login environment is captured once by the binary. Command construction
// needs an executable shell supported by the product, independently of SHELL
// (which may name fish/zsh/tcsh and remains unchanged in the base environment).
#[cfg(unix)]
fn command_shell() -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    ["/bin/bash", "/bin/sh"]
        .into_iter()
        .find(|path| {
            std::fs::metadata(path).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
        .map(str::to_owned)
}
#[cfg(windows)]
fn command_shell() -> Option<String> {
    std::env::var("COMSPEC").ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn current_wire_rejects_previous_hello_without_downgrade() {
        let local = Executor::local().unwrap();
        let hello = crate::wire::Hello {
            wire: crate::wire::VERSION - 1,
            build: "old-helper".into(),
            target: local.target_info().clone(),
        };
        let (client, server) = tokio::io::duplex(4096);
        let peer = tokio::spawn(async move {
            let mut connection = h2::server::handshake(server).await.unwrap();
            let (_, mut response) = connection.accept().await.unwrap().unwrap();
            response
                .send_response(http::Response::new(()), false)
                .unwrap()
                .send_data(serde_json::to_vec(&hello).unwrap().into(), true)
                .unwrap();
            while connection.accept().await.is_some() {}
        });
        assert!(matches!(
            Executor::remote(client).await,
            Err(ExecutionError::ProtocolMismatch {
                expected: crate::wire::VERSION,
                actual
            }) if actual == crate::wire::VERSION - 1
        ));
        tokio::time::timeout(Duration::from_secs(5), peer)
            .await
            .unwrap()
            .unwrap();
        local.close().await.unwrap();
    }

    #[tokio::test]
    async fn remote_executor_uses_the_helpers_reported_architecture() {
        let local = Executor::local().unwrap();
        assert_eq!(local.target_info().arch, std::env::consts::ARCH);
        let remote_arch = if std::env::consts::ARCH == "aarch64" {
            "x86_64"
        } else {
            "aarch64"
        };
        let mut target = local.target_info().clone();
        target.arch = remote_arch.into();
        let hello = crate::wire::Hello {
            wire: crate::wire::VERSION,
            build: "test-helper".into(),
            target,
        };
        let (client, server) = tokio::io::duplex(4096);
        let peer = tokio::spawn(async move {
            let mut connection = h2::server::handshake(server).await.unwrap();
            let (request, mut response) = connection.accept().await.unwrap().unwrap();
            assert_eq!(request.uri().path(), "/hello");
            response
                .send_response(http::Response::new(()), false)
                .unwrap()
                .send_data(serde_json::to_vec(&hello).unwrap().into(), true)
                .unwrap();
            assert!(connection.accept().await.is_none());
        });
        let remote = tokio::time::timeout(Duration::from_secs(5), Executor::remote(client))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(remote.target_info().arch, remote_arch);
        remote.close().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), peer)
            .await
            .unwrap()
            .unwrap();
    }
}
