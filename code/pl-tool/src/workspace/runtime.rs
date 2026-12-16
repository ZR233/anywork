//! Workspace tool resources and shared file mutation leases.
use crate::{
    execution_domain::DomainStorageIdentity,
    workspace::{AgentWorkspace, SessionFiles, WorkspaceMutability},
};
use pl_remote_helper::{Executor, TargetPath};
use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, OnceLock},
};
use tokio::sync::{Mutex, OwnedMutexGuard};

/// 由 workspace 类工具在注册时捕获的稳定运行时依赖。
///
/// 该对象统一持有 agent workspace、LSP 通知出口与写入串行化边界；调用级批准仍从
/// [`any_agent::tool::opaque::CallContext`] 读取，因此旧 plan 不会看到后续 workspace replacement。
#[derive(Clone)]
pub struct ToolWorkspace {
    workspace: AgentWorkspace,
    lsp_runtime: Option<pl_lsp::runtime::LspRuntimeRegistry>,
    storage: Option<DomainStorageIdentity>,
}

impl ToolWorkspace {
    pub fn new(workspace: AgentWorkspace) -> Self {
        Self {
            workspace,
            lsp_runtime: None,
            storage: None,
        }
    }

    pub fn with_lsp_runtime(
        mut self,
        runtime: Option<pl_lsp::runtime::LspRuntimeRegistry>,
    ) -> Self {
        self.lsp_runtime = runtime;
        self
    }

    pub(crate) fn with_session_files(mut self, files: SessionFiles) -> Self {
        self.workspace = self.workspace.with_session_files(files);
        self
    }

    pub fn with_storage_identity(mut self, storage: DomainStorageIdentity) -> Self {
        self.storage = Some(storage);
        self
    }

    pub fn workspace(&self) -> &AgentWorkspace {
        &self.workspace
    }

    /// Non-secret execution-policy identity; reconnecting services does not change it.
    pub fn authorization(&self) -> any_agent::tool::opaque::ToolAuthorization {
        any_agent::tool::opaque::ToolAuthorization::new(self.authorization_identity())
    }

    pub(crate) fn authorization_identity(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        let mut part = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        part(b"pl-tool/workspace-authorization/v1");
        part(self.workspace.root().as_os_str().as_encoded_bytes());
        part(self.workspace.project_root().as_os_str().as_encoded_bytes());
        part(match self.workspace.boundary() {
            super::WorkspaceBoundary::Confined => b"confined",
            super::WorkspaceBoundary::HostPermitted => b"host-permitted",
        });
        part(match self.workspace.mutability() {
            WorkspaceMutability::ReadOnly => b"read-only",
            WorkspaceMutability::ReadWrite => b"read-write",
        });
        match self.workspace.writable_paths() {
            None => part(b"all-project-paths"),
            Some(paths) => {
                part(b"selected-project-paths");
                let mut paths = paths.iter().collect::<Vec<_>>();
                paths.sort();
                paths.dedup();
                for path in paths {
                    part(path.as_os_str().as_encoded_bytes());
                }
            }
        }
        match self.workspace.session_files() {
            None => part(b"no-session-files"),
            Some(files) => {
                part(b"session-files");
                part(files.thread_key().as_bytes());
                part(if files.is_flat() { b"flat" } else { b"nested" });
            }
        }
        format!("pl.workspace:{}", hex::encode(hash.finalize()))
    }

    pub fn root(&self) -> &std::path::Path {
        self.workspace.root()
    }

    pub fn ensure_workspace_writable(&self) -> pl_protocol::Result<()> {
        if self.workspace.mutability() == WorkspaceMutability::ReadOnly {
            return Err(pl_protocol::PureError::ToolExecutionFailed {
                tool: "workspace".to_string(),
                error: "agent workspace is read-only".to_string(),
            });
        }
        Ok(())
    }

    /// 校验一次 Pure 内置文件 mutation 的最终解析路径。
    pub fn ensure_path_writable(&self, path: &std::path::Path) -> pl_protocol::Result<()> {
        self.workspace.ensure_path_writable(path)
    }

    /// Acquires the workspace mutation lease shared by file backends for this root.
    pub async fn write_lock(&self) -> WorkspaceWriteGuard {
        workspace_write_locks()
            .lock_for(self.storage_identity())
            .await
    }

    fn storage_identity(&self) -> DomainStorageIdentity {
        self.storage
            .clone()
            .unwrap_or_else(|| DomainStorageIdentity {
                stable_endpoint: DomainStorageIdentity::LOCAL_ENDPOINT.into(),
                canonical_root: dunce::canonicalize(self.root())
                    .unwrap_or_else(|_| self.root().to_path_buf())
                    .to_string_lossy()
                    .into_owned(),
            })
    }

    /// Wait for this workspace's write lease or the caller's cancellation.
    pub async fn write_lock_until_cancelled(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<WorkspaceWriteGuard, any_agent::thread::ThreadError> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(any_agent::thread::ThreadError::Cancelled),
            guard = self.write_lock() => Ok(guard),
        }
    }

    /// Returns the explicitly bound language-service capability for a file backend.
    pub fn lsp_runtime(&self) -> Option<pl_lsp::runtime::LspRuntimeRegistry> {
        self.lsp_runtime.clone()
    }

    /// Reserve each path in commit order, then release the write lease before
    /// starting any I/O. A cancelled waiter leaves delivery with the spawned task.
    pub(crate) async fn notify_patch(
        &self,
        changes: Vec<FileNotification>,
        guard: Option<WorkspaceWriteGuard>,
    ) {
        let Some(runtime) = self.lsp_runtime() else {
            return;
        };
        let endpoint = self.storage_identity().stable_endpoint;
        let pending: Vec<_> = changes
            .into_iter()
            .map(|change| {
                let ticket = NotificationTicket::reserve(endpoint.clone(), change.path.as_str());
                (ticket, change)
            })
            .collect();
        drop(guard);
        let mut deliveries = Vec::with_capacity(pending.len());
        for (ticket, change) in pending {
            let runtime = runtime.clone();
            deliveries.push(ticket.dispatch(async move {
                if change.deleted {
                    runtime
                        .notify_executor_file_deleted(&change.executor, &change.path)
                        .await;
                } else {
                    runtime
                        .notify_executor_file_changed(&change.executor, &change.path)
                        .await;
                }
            }));
        }
        for delivery in deliveries {
            if let Err(error) = delivery.await {
                tracing::warn!(%error, "LSP patch notification failed");
            }
        }
    }
}

impl fmt::Debug for ToolWorkspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolWorkspace")
            .field("workspace", &self.workspace)
            .field("lsp_runtime", &self.lsp_runtime.is_some())
            .finish()
    }
}

/// Owned cooperative file-mutation lease; dropping it admits the next writer.
pub type WorkspaceWriteGuard = OwnedMutexGuard<()>;

#[derive(Default)]
struct WorkspaceWriteLocks {
    locks: std::sync::Mutex<
        std::collections::HashMap<DomainStorageIdentity, std::sync::Weak<Mutex<()>>>,
    >,
}

impl WorkspaceWriteLocks {
    async fn lock_for(&self, key: DomainStorageIdentity) -> WorkspaceWriteGuard {
        let lock = {
            let mut locks = self
                .locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            locks.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = locks.get(&key).and_then(std::sync::Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(Mutex::new(()));
                locks.insert(key, Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
    }
}

fn workspace_write_locks() -> &'static WorkspaceWriteLocks {
    static LOCKS: OnceLock<WorkspaceWriteLocks> = OnceLock::new();
    LOCKS.get_or_init(WorkspaceWriteLocks::default)
}

/// One confirmed file mutation, recorded while the workspace write lease was held.
#[derive(Debug, Clone)]
pub(crate) struct FileNotification {
    pub(crate) executor: Executor,
    pub(crate) path: TargetPath,
    pub(crate) deleted: bool,
}

type NotificationKey = (String, String);
type Completion = tokio_util::sync::CancellationToken;
type NotificationTails = std::sync::Mutex<HashMap<NotificationKey, std::sync::Weak<Completion>>>;

fn tails() -> &'static NotificationTails {
    static TAILS: OnceLock<NotificationTails> = OnceLock::new();
    TAILS.get_or_init(Default::default)
}

/// Only the last pending delivery for a physical path is indexed. A successor
/// waits for its predecessor, never for another file or a later patch.
struct NotificationTicket {
    key: NotificationKey,
    previous: Option<Arc<Completion>>,
    done: Arc<Completion>,
}

impl NotificationTicket {
    fn reserve(endpoint: String, path: &str) -> Self {
        let key = (endpoint, path.to_owned());
        let done = Arc::new(Completion::new());
        let previous = tails()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone(), Arc::downgrade(&done))
            .and_then(|weak| weak.upgrade());
        Self {
            key,
            previous,
            done,
        }
    }

    fn dispatch(
        mut self,
        send: impl Future<Output = ()> + Send + 'static,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            if let Some(previous) = self.previous.take() {
                previous.cancelled().await;
            }
            send.await;
            drop(self);
        })
    }
}

impl Drop for NotificationTicket {
    fn drop(&mut self) {
        let mut tails = tails()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if tails
            .get(&self.key)
            .is_some_and(|tail| tail.ptr_eq(&Arc::downgrade(&self.done)))
        {
            tails.remove(&self.key);
        }
        drop(tails);
        self.done.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn shared_endpoint_roots_serialize_without_blocking_another_endpoint() {
        let target = |endpoint: &str, root: &str| {
            ToolWorkspace::new(AgentWorkspace::local(root)).with_storage_identity(
                DomainStorageIdentity {
                    stable_endpoint: endpoint.into(),
                    canonical_root: root.into(),
                },
            )
        };
        let project = target("project", "/same/repo");
        let alias = target("project", "/same/repo");
        let independent = target("another-machine", "/same/repo");
        let owner = project.write_lock().await;
        let cancel = CancellationToken::new();
        let mut alias_waiter = Box::pin(alias.write_lock_until_cancelled(&cancel));
        assert!(futures::poll!(alias_waiter.as_mut()).is_pending());
        assert!(futures::poll!(Box::pin(independent.write_lock()).as_mut()).is_ready());
        cancel.cancel();
        assert_eq!(
            alias_waiter.await.unwrap_err().to_string(),
            any_agent::thread::ThreadError::Cancelled.to_string()
        );
        drop(owner);
        assert!(futures::poll!(Box::pin(alias.write_lock()).as_mut()).is_ready());
    }

    #[tokio::test]
    async fn cancelled_patch_waiter_preserves_path_order_without_blocking_other_files() {
        let reserve = |path| NotificationTicket::reserve("test-endpoint".into(), path);
        let (release, blocked) = tokio::sync::oneshot::channel();
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let first = sent.clone();
        drop(reserve("a").dispatch(async move {
            blocked.await.unwrap();
            first.send("deleted").unwrap();
        }));
        let second = sent.clone();
        let recreate = reserve("a").dispatch(async move {
            second.send("created").unwrap();
        });
        let independent = reserve("b").dispatch(async move {
            sent.send("other").unwrap();
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), independent)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received.try_recv().unwrap(), "other");
        assert!(received.try_recv().is_err());
        release.send(()).unwrap();
        recreate.await.unwrap();
        assert_eq!(received.try_recv().unwrap(), "deleted");
        assert_eq!(received.try_recv().unwrap(), "created");
        assert!(
            !tails()
                .lock()
                .unwrap()
                .keys()
                .any(|(endpoint, _)| endpoint == "test-endpoint")
        );
    }
}
