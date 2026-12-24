//! Directory users and registry-owned, cancellation-safe final reclamation.
use super::error::ShutdownOutcome;
use super::registry::join_task;
use super::{
    LspAvailabilityKind, LspLifecyclePhase, LspResult, LspRuntimeError, LspRuntimeRegistry,
};
use crate::host::LspHostBackend;
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use pl_remote_helper::Executor;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

pub(super) type DirectoryLeases = Arc<Mutex<BTreeMap<PathBuf, Arc<DirectoryLease>>>>;

#[derive(Default)]
pub(super) struct DirectoryLease {
    gate: tokio::sync::Mutex<()>,
    members: Mutex<DirectoryMembers>,
    tool_readiness: tokio::sync::watch::Sender<(u64, bool)>,
}

#[derive(Default)]
struct DirectoryMembers {
    users: usize,
    owners: BTreeMap<Arc<str>, usize>,
    closing: bool,
    closed: bool,
    release: Option<ReleaseTask>,
}

#[derive(Clone)]
struct ReleaseTask(Shared<BoxFuture<'static, ShutdownOutcome>>);

impl ReleaseTask {
    fn finished(&self) -> bool {
        self.0.peek().is_some()
    }

    async fn wait(&self) -> LspResult<()> {
        self.0.clone().await.into_result()
    }
}

struct WorkspaceUser {
    registry: LspRuntimeRegistry,
    root: PathBuf,
    directory: Arc<DirectoryLease>,
    owner: Option<Arc<str>>,
    closed: AtomicBool,
    runtime: tokio::runtime::Handle,
}

impl WorkspaceUser {
    fn release(&self) -> Option<ReleaseTask> {
        let mut members = self
            .directory
            .members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let first_release = !self.closed.swap(true, Ordering::AcqRel);
        if first_release {
            members.users -= 1;
            if let Some(owner) = &self.owner {
                let count = members.owners.get_mut(owner).expect("registered LSP user");
                *count -= 1;
                if *count == 0 {
                    members.owners.remove(owner);
                    self.registry.emit_update();
                }
            }
        }
        if !members.closing && members.release.is_some() {
            // A completed release belongs to this directory generation. Never
            // reclaim a later directory just because this old user is closed again.
            return members.release.clone();
        }
        if !members.closed && self.registry.execution_closed() {
            // An individual close can race ahead of the disconnect observer.
            // Join the directory drain rather than treating this as a healthy
            // non-last user release on a still usable workspace.
            members.closed = true;
            members.closing = true;
        } else if first_release && !members.closed && members.users == 0 {
            members.closing = true;
        }
        if !members.closing {
            return members.release.clone();
        }
        Some(start_release(
            &self.registry,
            &self.root,
            &self.directory,
            &self.runtime,
            &mut members,
        ))
    }
}

impl Drop for WorkspaceUser {
    fn drop(&mut self) {
        self.release();
    }
}

/// One directory user. Clones share that user; closing any clone invalidates all
/// of them. A distinct acquisition is required for each independent Thread.
#[derive(Clone)]
pub struct LspWorkspaceLease(Arc<WorkspaceUser>);

#[derive(Debug)]
pub enum LspWorkspaceRelease {
    Released,
    ReleasedWithIssues {
        issue_count: usize,
    },
    DisconnectedProcessRetained {
        executor_id: pl_remote_helper::ExecutorId,
        issue_count: usize,
    },
}

impl std::fmt::Debug for LspWorkspaceLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LspWorkspaceLease")
            .field("root", &self.0.root)
            .field("closed", &self.is_closed())
            .finish()
    }
}

impl LspWorkspaceLease {
    /// Watches entry and exit from the readiness required to expose language queries.
    pub fn subscribe_tool_readiness(&self) -> tokio::sync::watch::Receiver<(u64, bool)> {
        self.0.directory.tool_readiness.subscribe()
    }

    pub fn workspace_root(&self) -> &Path {
        &self.0.root
    }

    /// Tests whether both handles belong to the same registered directory user.
    pub fn is_same_lease(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The immutable registry partition this directory user acquired.
    pub fn registry(&self) -> &LspRuntimeRegistry {
        &self.0.registry
    }

    /// The product identity recorded when this directory user was admitted.
    pub fn owner(&self) -> Option<&str> {
        self.0.owner.as_deref()
    }

    /// Qualifies a retained user against the exact partition and canonical root.
    pub fn is_bound_to(&self, registry: &LspRuntimeRegistry, root: &Path) -> bool {
        !self.is_closed()
            && Arc::ptr_eq(&self.0.registry.state, &registry.state)
            && self.workspace_root() == root
    }

    pub fn is_closed(&self) -> bool {
        self.0.registry.execution_closed()
            || self.0.closed.load(Ordering::Acquire)
            || self
                .0
                .directory
                .members
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .closed
    }

    /// Release this user immediately and await final reclamation when it was the
    /// last user. Starting close is synchronous so cancelled callers, synchronous
    /// binding replacement and Drop all leave cleanup owned by the registry.
    /// Repeating close retries an unsuccessful final reclamation.
    pub fn close(&self) -> impl Future<Output = LspResult<()>> + Send + 'static {
        let task = self.0.release();
        self.0.registry.emit_update();
        async move {
            match task {
                Some(task) => task.wait().await,
                None => Ok(()),
            }
        }
    }

    /// Retire a workspace user, distinguishing release with diagnostics from
    /// unconfirmed release. Pass the original executor only after revoking the
    /// user's access and establishing that this is an ordinary shared workspace
    /// with no private LSP-owned resources to release. Only lost process receipts
    /// after the local drain can remain with the original global partition.
    pub async fn retire_user(
        &self,
        disconnected_shared_executor: Option<&Executor>,
    ) -> LspResult<LspWorkspaceRelease> {
        match self.close().await {
            Ok(()) => Ok(LspWorkspaceRelease::Released),
            Err(LspRuntimeError::ReleasedWithIssues { issues }) => {
                Ok(LspWorkspaceRelease::ReleasedWithIssues {
                    issue_count: issues.len(),
                })
            }
            Err(LspRuntimeError::ReleaseUnconfirmed {
                issues,
                disconnected_process_executor: Some(id),
            }) if disconnected_shared_executor.is_some_and(|executor| {
                !executor.is_local() && executor.id() == id && executor.is_closed()
            }) && self.0.registry.owns_disconnected_partition(id) =>
            {
                Ok(LspWorkspaceRelease::DisconnectedProcessRetained {
                    executor_id: id,
                    issue_count: issues.len(),
                })
            }
            Err(error) => Err(error),
        }
    }

    /// Refresh the existing user's execution binding after tool/transport
    /// refresh. This never acquires another directory reference.
    pub async fn refresh_configuration(
        &self,
        host: Option<Arc<dyn LspHostBackend>>,
        defaults_directory: Option<PathBuf>,
    ) -> LspResult<()> {
        // Waiting for this directory's gate deliberately holds no partition lifecycle
        // lock, so a slow reclamation here cannot stall unrelated directories or a
        // partition shutdown queued behind it. Closed state is re-verified below.
        let _gate = self.0.directory.gate.lock().await;
        if self.is_closed() {
            return Err(LspRuntimeError::Unavailable(
                "LSP workspace lease is closed".into(),
            ));
        }
        self.0
            .registry
            .bind_workspace(&self.0.root, host, BTreeMap::new(), defaults_directory)
            .await;
        self.0
            .registry
            .refresh_workspace_configuration(&self.0.root)
            .await;
        Ok(())
    }

    /// Keep the latest explicit probe result for this active executor and root.
    pub async fn retain_probe_result(&self) -> LspResult<()> {
        let _gate = self.0.directory.gate.lock().await;
        if self.is_closed() {
            return Err(LspRuntimeError::Unavailable(
                "LSP workspace lease is closed".into(),
            ));
        }
        let mut snapshots = self.0.registry.snapshots_for_workspace(&self.0.root).await;
        for snapshot in &mut snapshots {
            if snapshot.phase == LspLifecyclePhase::Ready {
                snapshot.phase = LspLifecyclePhase::Stopped;
                snapshot.availability_kind = LspAvailabilityKind::Unavailable;
                snapshot.availability_message =
                    Some("LSP workspace released after successful initialization".into());
            }
            snapshot.diagnostic_count = 0;
            snapshot.activity_kind = super::LspActivityKind::Idle;
            snapshot.activity_title = None;
            snapshot.activity_message = None;
            snapshot.activity_percentage = None;
        }
        let mut state = self.0.registry.state.lock().await;
        if self.is_closed() {
            return Err(LspRuntimeError::Unavailable(
                "LSP workspace lease is closed".into(),
            ));
        }
        let workspace = state.workspaces.get_mut(&self.0.root).ok_or_else(|| {
            LspRuntimeError::Unavailable("LSP workspace is not configured".into())
        })?;
        workspace.probe = Some(super::registry::RetainedProbe {
            owner: self.0.owner.clone(),
            servers: snapshots,
        });
        self.0.registry.emit_update();
        Ok(())
    }

    /// Retry configuration without touching a directory borrowed by another owner.
    pub async fn retry_probe_configuration(&self) -> LspResult<()> {
        let _gate = self.0.directory.gate.lock().await;
        if self.is_closed() {
            return Err(LspRuntimeError::Unavailable(
                "LSP workspace lease is closed".into(),
            ));
        }
        if let Some(owner) = self.owner() {
            self.0.directory.check_mutation_owner(owner)?;
        }
        self.0
            .registry
            .retry_workspace_configuration(&self.0.root)
            .await;
        Ok(())
    }

    /// Wait for the current scan and each member's initialization outcome, not
    /// for their long-running lifetime tasks. Used by explicit short-lived probes.
    pub async fn wait_initialized(&self) -> LspResult<()> {
        let mut updates = self.0.registry.subscribe();
        loop {
            if self.is_closed() {
                return Err(LspRuntimeError::Unavailable(
                    "LSP workspace lease is closed".into(),
                ));
            }
            let state = self.0.registry.state.lock().await;
            let workspace = state.workspaces.get(&self.0.root).ok_or_else(|| {
                LspRuntimeError::Unavailable("LSP workspace is not configured".into())
            })?;
            let finished = workspace.has_scanned
                && !workspace.scan_pending
                && workspace.servers.values().all(|server| {
                    matches!(
                        server.phase,
                        LspLifecyclePhase::Ready
                            | LspLifecyclePhase::Failed
                            | LspLifecyclePhase::Disabled
                            | LspLifecyclePhase::Stopped
                    )
                });
            drop(state);
            if finished {
                return Ok(());
            }
            let _ = updates.recv().await;
        }
    }
}

impl LspRuntimeRegistry {
    pub(super) fn publish_tool_readiness(&self, root: &Path, ready: bool) {
        let directories = self
            .directories
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(directory) = directories.get(root) {
            directory
                .tool_readiness
                .send_if_modified(|(revision, previous)| {
                    if *previous == ready {
                        return false;
                    }
                    *revision += 1;
                    *previous = ready;
                    true
                });
        }
    }
}

fn start_release(
    registry: &LspRuntimeRegistry,
    root: &Path,
    directory: &Arc<DirectoryLease>,
    runtime: &tokio::runtime::Handle,
    members: &mut DirectoryMembers,
) -> ReleaseTask {
    if let Some(task) = &members.release
        && !task.finished()
    {
        return task.clone();
    }
    let owner = registry.clone();
    let root = root.to_owned();
    let directory = directory.clone();
    let task = runtime.spawn(async move {
        let _gate = directory.gate.lock().await;
        let result = owner.reclaim_workspace(&root).await;
        if result.released() {
            let mut directories = owner
                .directories
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut members = directory
                .members
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            members.closing = false;
            if (members.users == 0 || members.closed)
                && directories
                    .get(&root)
                    .is_some_and(|entry| Arc::ptr_eq(entry, &directory))
            {
                directories.remove(&root);
            }
        }
        owner.emit_update();
        result
    });
    // Replaying the same outcome preserves the original errors for concurrent
    // close callers. Dropping a waiter does not cancel the spawned owner.
    let task = ReleaseTask(
        async move {
            match task.await {
                Ok(outcome) => outcome,
                Err(error) => {
                    let mut outcome = ShutdownOutcome::default();
                    outcome.record(Err(LspRuntimeError::shutdown_step(
                        "LSP directory reclamation task failed",
                        error,
                    )));
                    outcome
                }
            }
        }
        .boxed()
        .shared(),
    );
    members.release = Some(task.clone());
    task
}

impl LspRuntimeRegistry {
    /// Acquire a user in this stable execution endpoint. `root` must be the
    /// execution host's canonical workspace root (not a local alias of SSH paths).
    /// Configuration preparation is managed in the background.
    pub async fn acquire_workspace(
        &self,
        root: impl AsRef<Path>,
        host: Option<Arc<dyn LspHostBackend>>,
        defaults_directory: Option<PathBuf>,
    ) -> LspResult<LspWorkspaceLease> {
        self.acquire_workspace_user(root.as_ref(), host, defaults_directory, None, false)
            .await
    }

    /// Admit an attributed directory user. An explicit probe must not rebind
    /// or restart resources currently borrowed by a different owner.
    pub async fn acquire_owned_workspace(
        &self,
        root: &Path,
        host: Option<Arc<dyn LspHostBackend>>,
        defaults_directory: Option<PathBuf>,
        owner: &str,
    ) -> LspResult<LspWorkspaceLease> {
        self.acquire_workspace_user(root, host, defaults_directory, Some(owner.into()), false)
            .await
    }

    pub async fn acquire_probe_workspace(
        &self,
        root: &Path,
        host: Option<Arc<dyn LspHostBackend>>,
        defaults_directory: Option<PathBuf>,
        owner: &str,
    ) -> LspResult<LspWorkspaceLease> {
        self.acquire_workspace_user(root, host, defaults_directory, Some(owner.into()), true)
            .await
    }

    async fn acquire_workspace_user(
        &self,
        root: &Path,
        host: Option<Arc<dyn LspHostBackend>>,
        defaults_directory: Option<PathBuf>,
        owner: Option<Arc<str>>,
        probe: bool,
    ) -> LspResult<LspWorkspaceLease> {
        let root = root.to_owned();
        let runtime = tokio::runtime::Handle::current();
        loop {
            if self.execution_closed() {
                return Err(LspRuntimeError::Unavailable(
                    "LSP executor is closed".into(),
                ));
            }
            let directory = self
                .directories
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(root.clone())
                .or_default()
                .clone();
            // Neither this directory's gate nor its release is awaited while holding the
            // partition lifecycle lock: one slow reclamation must not block unrelated
            // directories in this partition, nor a shutdown queued behind it.
            let gate = directory.gate.lock().await;
            // Re-admission: the registered directory may have been replaced or removed,
            // and the partition may have stopped, while this caller waited.
            if !self
                .directories
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&root)
                .is_some_and(|entry| Arc::ptr_eq(entry, &directory))
            {
                drop(gate);
                continue;
            }
            if self.state.lock().await.closed || self.execution_closed() {
                return Err(LspRuntimeError::Unavailable(
                    "LSP runtime is stopped".into(),
                ));
            }
            let pending = {
                let mut members = directory
                    .members
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if members.closed || members.closing {
                    Some(start_release(
                        self,
                        &root,
                        &directory,
                        &runtime,
                        &mut members,
                    ))
                } else {
                    if probe && let Some(owner) = owner.as_deref() {
                        members.check_mutation_owner(owner)?;
                    }
                    members.users += 1;
                    if let Some(owner) = &owner {
                        *members.owners.entry(owner.clone()).or_default() += 1;
                    }
                    None
                }
            };
            if let Some(task) = pending {
                drop(gate);
                task.wait().await?;
                continue;
            }
            // Construct the drop guard before any further await: cancellation
            // during assembly must not strand the newly registered user.
            let lease = LspWorkspaceLease(Arc::new(WorkspaceUser {
                registry: self.clone(),
                root: root.clone(),
                directory: directory.clone(),
                owner,
                closed: AtomicBool::new(false),
                runtime: runtime.clone(),
            }));
            // Binding compares the live execution identity, not just the directory
            // path. Equivalent handles preserve healthy servers; a genuinely replaced
            // SSH workspace must not keep using the previous host.
            self.bind_workspace(&root, host, BTreeMap::new(), defaults_directory)
                .await;
            // A partition shutdown may have started while this directory was admitted.
            // Dropping the lease releases the user again instead of handing out a
            // directory that is already being reclaimed.
            if self.state.lock().await.closed || self.execution_closed() {
                drop(lease);
                return Err(LspRuntimeError::Unavailable(
                    "LSP runtime is stopped".into(),
                ));
            }
            self.emit_update();
            return Ok(lease);
        }
    }

    pub(super) async fn close_directory_users(&self) -> (Vec<PathBuf>, Vec<LspResult<()>>) {
        let runtime = tokio::runtime::Handle::current();
        let (roots, tasks): (Vec<_>, Vec<_>) = self
            .directories
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(root, directory)| {
                let mut members = directory
                    .members
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                members.closed = true;
                members.closing = true;
                (
                    root.clone(),
                    start_release(self, root, directory, &runtime, &mut members),
                )
            })
            .unzip();
        let outcomes = futures::future::join_all(tasks.iter().map(ReleaseTask::wait)).await;
        (roots, outcomes)
    }

    pub(super) async fn reclaim_workspace(&self, root: &Path) -> ShutdownOutcome {
        let tasks = {
            let mut state = self.state.lock().await;
            let Some(workspace) = state.workspaces.get_mut(root) else {
                return ShutdownOutcome::default();
            };
            workspace.configured = false;
            workspace.scan_cancel.cancel();
            for server in workspace.servers.values_mut() {
                server.cancel.cancel();
                if let Some(client) = &server.client {
                    client.cancel();
                }
            }
            workspace.tasks.clone()
        };
        // A JoinError indicates a failed but finished task. It says nothing
        // about its client process: release still requires every client below.
        let worker_issues = futures::future::join_all(tasks.iter().map(join_task))
            .await
            .into_iter()
            .filter_map(Result::err)
            .map(|error| Arc::new(LspRuntimeError::shutdown_step("LSP worker failed", error)))
            .collect::<Vec<_>>();
        let (clients, mut outcome) = {
            let mut state = self.state.lock().await;
            let workspace = state.workspaces.get_mut(root).expect("owned workspace");
            workspace.worker_issues.extend(worker_issues);
            let mut outcome = ShutdownOutcome::default();
            outcome.record_issues(workspace.worker_issues.clone());
            let mut clients = workspace.retired_clients.clone();
            clients.extend(
                workspace
                    .servers
                    .values()
                    .filter_map(|server| server.client.clone()),
            );
            clients.extend(
                workspace
                    .retiring
                    .values()
                    .map(|(_, client)| client.clone()),
            );
            clients.sort_by_key(|client| Arc::as_ptr(client) as usize);
            clients.dedup_by_key(|client| Arc::as_ptr(client) as usize);
            (clients, outcome)
        };
        for result in
            futures::future::join_all(clients.iter().map(|client| client.shutdown())).await
        {
            outcome.record(result);
        }
        if !outcome.released() {
            return outcome;
        }
        let mut state = self.state.lock().await;
        if let Some(workspace) = state.workspaces.remove(root)
            && !state.closed
            && workspace.probe.is_some()
        {
            state.workspaces.insert(
                root.to_owned(),
                super::registry::LspWorkspaceState {
                    probe: workspace.probe,
                    ..Default::default()
                },
            );
        }
        outcome
    }
}

impl DirectoryMembers {
    fn check_mutation_owner(&self, owner: &str) -> LspResult<()> {
        let attributed = self.owners.get(owner).copied().unwrap_or_default();
        if attributed != self.users {
            return Err(LspRuntimeError::Unavailable(
                "LSP workspace is in use by another owner".into(),
            ));
        }
        Ok(())
    }
}

impl DirectoryLease {
    pub(super) fn active_owners(&self) -> Vec<Arc<str>> {
        let members = self
            .members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if members.closed {
            return Vec::new();
        }
        members.owners.keys().cloned().collect()
    }

    pub(super) fn check_mutation_owner(&self, owner: &str) -> LspResult<()> {
        let members = self
            .members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if members.closed || members.closing {
            return Err(LspRuntimeError::Unavailable(
                "LSP workspace is closing".into(),
            ));
        }
        members.check_mutation_owner(owner)
    }

    pub(super) async fn lock_admission(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.gate.lock().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_remote_helper::Executor;
    use std::time::Duration;

    #[tokio::test]
    async fn same_absolute_root_keeps_executor_and_lease_attribution_separate()
    -> Result<(), Box<dyn std::error::Error>> {
        let registry = LspRuntimeRegistry::new();
        let executor_a = Executor::local()?;
        let executor_b = Executor::local()?;
        let root = Path::new(&executor_a.target_info().initial_directory);
        let a = registry.execution_scope_for(&executor_a)?;
        let b = registry.execution_scope_for(&executor_b)?;
        let lease_a = a.acquire_owned_workspace(root, None, None, "a").await?;
        let lease_b = b.acquire_owned_workspace(root, None, None, "b").await?;
        let shared_a = a
            .acquire_owned_workspace(root, None, None, "shared")
            .await?;
        let attributed = registry.workspace_snapshots().await;
        let owners = |executor_id| {
            attributed
                .iter()
                .find(|workspace| {
                    workspace.executor_id == Some(executor_id) && workspace.workspace_root == root
                })
                .map(|workspace| {
                    workspace
                        .owners
                        .iter()
                        .map(|owner| owner.as_ref())
                        .collect::<Vec<&str>>()
                })
        };
        assert_eq!(owners(executor_a.id()), Some(vec!["a", "shared"]));
        assert_eq!(owners(executor_b.id()), Some(vec!["b"]));
        assert!(a.reset_owned_workspace(root, "a", None).await.is_err());
        assert!(
            a.acquire_probe_workspace(root, None, None, "a")
                .await
                .is_err()
        );
        assert!(b.reset_owned_workspace(root, "a", None).await.is_err());

        // Implicitly dropping one user removes only its project qualification.
        drop(shared_a);
        let observed = registry.workspace_snapshots().await;
        assert!(observed.iter().all(|workspace| {
            !workspace
                .owners
                .iter()
                .any(|owner| owner.as_ref() == "shared")
        }));
        a.reset_owned_workspace(root, "a", None).await?;

        lease_a.retain_probe_result().await?;
        lease_a.close().await?;
        lease_b.retain_probe_result().await?;
        lease_b.close().await?;
        registry.forget_owned_workspace_probes("a").await;
        let retained = registry.workspace_snapshots().await;
        assert_eq!(retained.len(), 1);
        assert_eq!(retained[0].executor_id, Some(executor_b.id()));
        assert_eq!(&*retained[0].owners[0], "b");
        registry.shutdown().await?;
        executor_a.close().await?;
        executor_b.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn admission_does_not_wait_behind_a_queued_partition_shutdown()
    -> Result<(), Box<dyn std::error::Error>> {
        let registry = LspRuntimeRegistry::new();
        let executor = Executor::local()?;
        let partition = registry.execution_scope_for(&executor)?;
        let root = Path::new(&executor.target_info().initial_directory);

        // A partition writer queued behind another directory's slow release must not
        // stall admission of an unrelated directory.
        let writer = partition.lifecycle.lock().await;
        let lease = tokio::time::timeout(
            Duration::from_secs(5),
            partition.acquire_workspace(root, None, None),
        )
        .await??;
        drop(writer);
        lease.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn admission_reverifies_a_stopped_partition() -> Result<(), Box<dyn std::error::Error>> {
        let registry = LspRuntimeRegistry::new();
        let executor = Executor::local()?;
        let partition = registry.execution_scope_for(&executor)?;
        let root = Path::new(&executor.target_info().initial_directory);

        partition.state.lock().await.closed = true;
        let error = partition
            .acquire_workspace(root, None, None)
            .await
            .expect_err("a stopped partition must not admit a new directory user");
        assert!(error.to_string().contains("stopped"), "{error}");
        Ok(())
    }
}
