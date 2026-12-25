//! Workspace-scoped runtime ownership and managed background work.
use super::error::ShutdownOutcome;
use super::{
    LspActivityKind, LspAvailabilityKind, LspLifecyclePhase, LspResult, LspRuntimeError,
    LspServerSnapshot, ResolvedLspServer,
};
use crate::catalog::LspUserServerConfig;
use crate::client::LspClient;
use crate::host::LspHostBackend;
use crate::query::{LspDiagnostic, LspQuery, LspQueryResult};
use pl_remote_helper::{Executor, ExecutorId};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex, broadcast};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

/// A join handle is retained until the task has actually finished, even if a
/// shutdown caller is cancelled while awaiting it.
pub(super) type ManagedTask = Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>;

pub(super) async fn join_task(task: &ManagedTask) -> Result<(), tokio::task::JoinError> {
    let mut guard = task.lock().await;
    let result = match guard.as_mut() {
        Some(task) => task.await,
        None => return Ok(()),
    };
    guard.take();
    result
}

#[derive(Clone)]
pub struct LspRuntimeRegistry {
    pub(super) state: Arc<Mutex<LspRuntimeState>>,
    pub(super) lifecycle: Arc<Mutex<()>>,
    pub(super) updates: broadcast::Sender<()>,
    pub(super) directories: super::lease::DirectoryLeases,
    scopes: std::sync::Weak<std::sync::Mutex<ExecutionScopes>>,
    _scope_owner: Option<Arc<std::sync::Mutex<ExecutionScopes>>>,
    pub(super) is_global: bool,
    execution: Option<(ExecutorId, CancellationToken)>,
}

#[derive(Default)]
struct ExecutionScopes {
    partitions: BTreeMap<ExecutorId, LspRuntimeRegistry>,
    retired_issues: Vec<Arc<LspRuntimeError>>,
    stop: CancellationToken,
    observers: TaskTracker,
}
impl Drop for ExecutionScopes {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
impl std::fmt::Debug for LspRuntimeRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LspRuntimeRegistry").finish_non_exhaustive()
    }
}
impl Default for LspRuntimeRegistry {
    fn default() -> Self {
        Self::new()
    }
}
impl LspRuntimeRegistry {
    pub fn new() -> Self {
        let (updates, _) = broadcast::channel(64);
        let scopes = Arc::new(std::sync::Mutex::new(ExecutionScopes::default()));
        Self {
            state: Arc::new(Mutex::new(LspRuntimeState::default())),
            lifecycle: Arc::new(Mutex::new(())),
            updates,
            directories: Default::default(),
            scopes: Arc::downgrade(&scopes),
            _scope_owner: Some(scopes),
            is_global: true,
            execution: None,
        }
    }
    /// A partition belongs to one concrete executor generation.
    pub fn execution_scope_for(&self, executor: &Executor) -> LspResult<Self> {
        let stopped = || LspRuntimeError::Unavailable("LSP execution scope is stopped".into());
        let owner = self.scopes.upgrade().ok_or_else(stopped)?;
        let mut scopes = owner.lock().expect("LSP execution scopes are not poisoned");
        if scopes.stop.is_cancelled() || executor.is_closed() {
            return Err(stopped());
        }
        let id = executor.id();
        if let Some(partition) = scopes.partitions.get(&id) {
            return Ok(partition.clone());
        }
        let closing = executor.closing_signal();
        let partition = Self {
            state: Default::default(),
            lifecycle: Default::default(),
            directories: Default::default(),
            updates: self.updates.clone(),
            scopes: self.scopes.clone(),
            _scope_owner: None,
            is_global: false,
            execution: Some((id, closing.clone())),
        };
        scopes.partitions.insert(id, partition.clone());

        let owner = self.scopes.clone();
        let stop = scopes.stop.clone();
        scopes.observers.spawn(async move {
            tokio::select! {
                () = stop.cancelled() => return,
                () = closing.cancelled() => {}
            }
            let partition = owner.upgrade().and_then(|owner| {
                owner
                    .lock()
                    .expect("LSP execution scopes are not poisoned")
                    .partitions
                    .get(&id)
                    .cloned()
            });
            if let Some(partition) = partition
                && let Err(error) = partition.shutdown_partition(true).await
            {
                let (reason, issue_count) = match error {
                    LspRuntimeError::ReleasedWithIssues { issues } => ("released_with_issues", issues.len()),
                    LspRuntimeError::ReleaseUnconfirmed { issues, .. } => ("release_unconfirmed", issues.len()),
                    _ => ("unexpected_shutdown_failure", 1),
                };
                tracing::warn!(executor_id = %id, reason, issue_count, "LSP execution partition reclamation");
            }
        });
        Ok(partition)
    }

    pub(super) fn execution_closed(&self) -> bool {
        self.execution
            .as_ref()
            .is_some_and(|(_, signal)| signal.is_cancelled())
    }

    pub(super) fn owns_disconnected_partition(&self, id: ExecutorId) -> bool {
        self.execution
            .as_ref()
            .is_some_and(|(original, closing)| *original == id && closing.is_cancelled())
            && self.scopes.upgrade().is_some_and(|owner| {
                let scopes = owner.lock().expect("LSP execution scopes are not poisoned");
                !scopes.stop.is_cancelled()
                    && scopes
                        .partitions
                        .get(&id)
                        .is_some_and(|partition| Arc::ptr_eq(&partition.state, &self.state))
            })
    }

    pub(super) fn partition_views(&self) -> Vec<Self> {
        let mut current = self.clone();
        current.is_global = false;
        current._scope_owner = None;
        let mut views = vec![current];
        if self.is_global {
            let owner = self
                .scopes
                .upgrade()
                .expect("global registry owns execution scopes");
            views.extend(
                owner
                    .lock()
                    .expect("LSP execution scopes are not poisoned")
                    .partitions
                    .values()
                    .cloned(),
            );
        }
        views
    }
    pub(super) fn directory_lease(
        &self,
        root: &std::path::Path,
    ) -> Option<Arc<super::lease::DirectoryLease>> {
        self.directories
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(root)
            .cloned()
    }

    pub(super) fn executor_id(&self) -> Option<ExecutorId> {
        self.execution.as_ref().map(|(id, _)| *id)
    }

    /// Remove only this owner's retained probes, without resolving paths or opening an executor.
    pub async fn forget_owned_workspace_probes(&self, owner: &str) {
        for partition in self.partition_views() {
            let mut state = partition.state.lock().await;
            let mut changed = false;
            state.workspaces.retain(|root, workspace| {
                if workspace
                    .probe
                    .as_ref()
                    .and_then(|probe| probe.owner.as_deref())
                    != Some(owner)
                {
                    return true;
                }
                workspace.probe = None;
                changed = true;
                workspace.configured || partition.directory_lease(root).is_some()
            });
            if changed {
                partition.emit_update();
            }
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.updates.subscribe()
    }
    pub async fn query(&self, query: LspQuery) -> LspResult<LspQueryResult> {
        let root = self.workspace_root_for_query(&query).await?;
        self.query_in_workspace(root, query).await
    }
    /// Confirm reclamation across all owned partitions, even when one fails.
    /// `ReleasedWithIssues` proves release, but reports a degraded shutdown.
    pub async fn shutdown(&self) -> LspResult<()> {
        if !self.is_global {
            return self.shutdown_partition(false).await;
        }
        let owner = self
            .scopes
            .upgrade()
            .expect("global registry owns execution scopes");
        let observers = {
            let scopes = owner.lock().expect("LSP execution scopes are not poisoned");
            scopes.stop.cancel();
            scopes.observers.close();
            scopes.observers.clone()
        };
        let views = self.partition_views();
        // An executor retirement may be waiting on its processes. It must not
        // delay the start of reclamation in unrelated partitions.
        let ((), outcomes) = tokio::join!(
            observers.wait(),
            futures::future::join_all(views.iter().map(|view| view.shutdown_partition(false)))
        );
        let mut outcome = ShutdownOutcome::default();
        outcome.record_issues(std::mem::take(
            &mut owner
                .lock()
                .expect("LSP execution scopes are not poisoned")
                .retired_issues,
        ));
        for result in outcomes {
            outcome.record(result);
        }
        outcome.into_result()
    }

    async fn shutdown_partition(&self, observed_close: bool) -> LspResult<()> {
        let _guard = self.lifecycle.lock().await;
        let roots = {
            let mut state = self.state.lock().await;
            state.closed = true;
            for workspace in state.workspaces.values_mut() {
                workspace.scan_cancel.cancel();
                for server in workspace.servers.values_mut() {
                    server.cancel.cancel();
                    if let Some(client) = &server.client {
                        client.cancel();
                    }
                }
            }
            state.workspaces.keys().cloned().collect::<Vec<_>>()
        };
        let (leased_roots, leased_outcomes) = self.close_directory_users().await;
        // Until callers of the old bare configuration entry points are migrated,
        // global shutdown must also reclaim workspaces without directory users.
        let bare_outcomes = futures::future::join_all(
            roots
                .iter()
                .filter(|root| !leased_roots.contains(root))
                .map(|root| self.reclaim_workspace(root)),
        )
        .await;
        let mut outcome = ShutdownOutcome::default();
        for result in leased_outcomes
            .into_iter()
            .chain(bare_outcomes.into_iter().map(ShutdownOutcome::into_result))
        {
            outcome.record(result);
        }
        let mut state = self.state.lock().await;
        // A prior retirement failure is diagnostic, not proof that the retry
        // failed and not a reason to skip the actual reclaim.
        outcome.record_issues(std::mem::take(&mut state.retirement_issues));
        if outcome.released() {
            state.workspaces.clear();
            self.directories
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            if let Some((id, _)) = &self.execution
                && let Some(owner) = self.scopes.upgrade()
            {
                let mut scopes = owner.lock().expect("LSP execution scopes are not poisoned");
                if (self.execution_closed() || scopes.stop.is_cancelled())
                    && scopes
                        .partitions
                        .get(id)
                        .is_some_and(|entry| Arc::ptr_eq(&entry.state, &self.state))
                {
                    scopes.partitions.remove(id);
                    if observed_close {
                        scopes.retired_issues.extend(outcome.issues.iter().cloned());
                    }
                }
            }
        } else if observed_close {
            state.retirement_issues.clone_from(&outcome.issues);
        }
        self.emit_update();
        outcome.into_result()
    }
    pub(crate) fn emit_update(&self) {
        let _ = self.updates.send(());
    }
}
pub(super) fn workspace_key(root: &std::path::Path) -> PathBuf {
    root.to_path_buf()
}
#[derive(Default)]
pub(super) struct LspRuntimeState {
    pub workspaces: BTreeMap<PathBuf, LspWorkspaceState>,
    pub closed: bool,
    retirement_issues: Vec<Arc<LspRuntimeError>>,
}
#[derive(Default)]
pub(super) struct LspWorkspaceState {
    pub tasks: Vec<ManagedTask>,
    pub worker_issues: Vec<Arc<LspRuntimeError>>,
    pub retired_clients: Vec<Arc<LspClient>>,
    pub configured: bool,
    pub has_scanned: bool,
    pub scan_pending: bool,
    pub servers: BTreeMap<String, LspRuntimeServerState>,
    pub host: Option<Arc<dyn LspHostBackend>>,
    pub defaults: BTreeMap<String, LspUserServerConfig>,
    pub defaults_directory: Option<PathBuf>,
    pub binding_identity: Option<String>,
    pub scan_generation: u64,
    pub member_generation: u64,
    pub scan_cancel: CancellationToken,
    pub errors: Vec<LspServerSnapshot>,
    pub probe: Option<RetainedProbe>,
    pub retiring: BTreeMap<String, (ManagedTask, Arc<LspClient>)>,
}
pub(super) struct RetainedProbe {
    pub owner: Option<Arc<str>>,
    pub servers: Vec<LspServerSnapshot>,
}

pub(super) struct LspRuntimeServerState {
    pub diagnostics: Arc<Mutex<HashMap<String, Vec<LspDiagnostic>>>>,
    pub resolved: ResolvedLspServer,
    pub fingerprint: String,
    pub configuration_path: Option<String>,
    pub phase: LspLifecyclePhase,
    pub availability_kind: LspAvailabilityKind,
    pub availability_message: Option<String>,
    pub last_checked_at: Option<i64>,
    pub client: Option<Arc<LspClient>>,
    pub generation: u64,
    pub cancel: CancellationToken,
    pub task: Option<ManagedTask>,
}
impl LspRuntimeServerState {
    pub fn healthy(&self) -> bool {
        self.phase == LspLifecyclePhase::Ready
            && self.client.as_ref().is_some_and(|client| client.is_ready())
    }
    pub fn set_phase(&mut self, phase: LspLifecyclePhase, message: Option<String>) {
        self.phase = phase;
        self.availability_kind = match phase {
            LspLifecyclePhase::Ready => LspAvailabilityKind::Available,
            LspLifecyclePhase::Disabled => LspAvailabilityKind::Disabled,
            LspLifecyclePhase::Failed | LspLifecyclePhase::Stopped => {
                LspAvailabilityKind::Unavailable
            }
            _ => LspAvailabilityKind::Checking,
        };
        self.availability_message = message;
        self.last_checked_at = Some(crate::clock::unix_seconds());
    }
    pub fn snapshot(&self, diagnostic_count: usize) -> LspServerSnapshot {
        // Liveness is an atomic read, not a probe or restart.
        let exited = self.phase == LspLifecyclePhase::Ready && !self.healthy();
        LspServerSnapshot {
            id: self.resolved.id.clone(),
            configuration_path: self.configuration_path.clone(),
            phase: if exited {
                LspLifecyclePhase::Failed
            } else {
                self.phase
            },
            display_name: self.resolved.display_name.clone(),
            extensions: self.resolved.extensions.clone(),
            language_ids: self.resolved.language_ids.clone(),
            availability_kind: if exited {
                LspAvailabilityKind::Unavailable
            } else {
                self.availability_kind.clone()
            },
            availability_message: if exited {
                Some("LSP connection closed".into())
            } else {
                self.availability_message.clone()
            },
            last_checked_at: self.last_checked_at,
            diagnostic_count,
            activity_kind: LspActivityKind::Idle,
            activity_title: None,
            activity_message: None,
            activity_percentage: None,
            last_error: None,
            last_error_at: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn executor_retirement_discards_old_partitions_and_keeps_independent_users()
    -> Result<(), Box<dyn std::error::Error>> {
        let registry = LspRuntimeRegistry::new();
        let executor = Executor::local()?;
        let root = std::path::Path::new(&executor.target_info().initial_directory);
        let active = registry.execution_scope_for(&executor)?;
        let native = active.acquire_workspace(root, None, None).await?;
        let acp = registry
            .execution_scope_for(&executor)?
            .acquire_workspace(root, None, None)
            .await?;
        native.close().await?;
        assert!(!acp.is_closed());

        let mut updated = registry.subscribe();
        for _ in 0..51 {
            let old_executor = Executor::local()?;
            let old = registry.execution_scope_for(&old_executor)?;
            let old_lease = old.acquire_workspace(root, None, None).await?;
            assert!(!old_lease.is_bound_to(&active, root));
            old_executor.close().await?;
            assert!(old_lease.is_closed());
            assert!(registry.execution_scope_for(&old_executor).is_err());
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while registry.partition_views().len() != 2 {
                    let _ = updated.recv().await;
                }
            })
            .await?;
            old_lease.close().await?;
            assert!(!acp.is_closed());
        }

        let (closed, reclaimed) = tokio::join!(executor.close(), registry.shutdown());
        closed?;
        reclaimed?;
        assert!(acp.is_closed());
        assert_eq!(registry.partition_views().len(), 1);
        Ok(())
    }
    #[tokio::test]
    async fn executor_retirement_releases_failed_workers_and_preserves_their_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        let registry = LspRuntimeRegistry::new();
        let executor = Executor::local()?;
        let root = std::path::Path::new(&executor.target_info().initial_directory);
        let partition = registry.execution_scope_for(&executor)?;
        let lease = partition.acquire_workspace(root, None, None).await?;
        partition
            .state
            .lock()
            .await
            .workspaces
            .get_mut(root)
            .unwrap()
            .tasks
            .extend(
                ["first LSP worker failure", "second LSP worker failure"].map(|message| {
                    let failed = tokio::spawn(async move { panic!("{message}") });
                    Arc::new(Mutex::new(Some(failed)))
                }),
            );
        let mut updates = registry.subscribe();
        executor.close().await?;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while registry.partition_views().len() != 1 {
                let _ = updates.recv().await;
            }
        })
        .await?;
        assert!(lease.is_closed());
        assert!(partition.directories.lock().unwrap().is_empty());
        assert!(partition.state.lock().await.workspaces.is_empty());
        let LspRuntimeError::ReleasedWithIssues { issues } = registry
            .shutdown()
            .await
            .expect_err("report both failures without retaining the partition")
        else {
            panic!("completed workers without retained clients must be reported as released");
        };
        assert_eq!(issues.len(), 2);
        for (issue, message) in issues
            .iter()
            .zip(["first LSP worker failure", "second LSP worker failure"])
        {
            let joined = std::error::Error::source(issue.as_ref())
                .and_then(|source| source.downcast_ref::<tokio::task::JoinError>())
                .expect("preserve the original join error");
            assert!(joined.is_panic());
            assert!(joined.to_string().contains(message));
        }
        Ok(())
    }
}
