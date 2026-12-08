//! Per-Thread `McpRuntime` ownership, `ThreadMcpStateSnapshot` projection, and lifecycle management.

use crate::studio::runtime::latest_observation::LatestObservation;
use crate::studio::runtime::latest_observation::validate_scope;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use crate::{McpScope, ThreadMcpLifecycleKind, ThreadMcpServerState, ThreadMcpStateSnapshot};
use anyhow::Result;
use pl_tool::command::WorkspaceExecutionBinding;
use pl_tool::mcp::{
    McpAvailabilityKind, McpAvailabilitySnapshot, McpResetScope, McpRuntime, McpRuntimeHandle,
    McpTurnLease,
};
use pl_tool::remote::SshWorkspaceBinding;
use pl_tool::workspace::ToolWorkspace;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use super::StudioThreadFactory;
use super::errors::resource_error;
use super::mcp_index::{ThreadMcpObservation, ThreadMcpSlot};
use super::mcp_refresh_tool::{McpToolCatalogStatus, ThreadMcpRefreshReceipt};
use super::thread_tools::CatalogPreparation;
use super::tool_bindings::ThreadToolLifetime;
use crate::config::ResolvedThreadMcpServer;
use crate::config::mcp_resource::ResolvedThreadMcpSnapshot;
use crate::studio::WorkspaceRecord;
use crate::thread_assembler::ThreadAssemblyError;

pub(super) struct ThreadMcpPreparation<'a> {
    pub thread_id: &'a str,
    pub lifetime: &'a Arc<ThreadToolLifetime>,
    pub project: &'a WorkspaceRecord,
    pub workspace: &'a ToolWorkspace,
    pub remote: Option<&'a SshWorkspaceBinding>,
    pub preparation: &'a CatalogPreparation,
    pub cancellation: &'a CancellationToken,
}

type McpCloseResult = Result<(), Arc<ThreadAssemblyError>>;
type McpCloseCompletion =
    futures::future::Shared<futures::future::BoxFuture<'static, McpCloseResult>>;

/// Serializes projection pause/resume with snapshot publication.
///
/// The same thread may re-enter from a synchronous emit observer. A nested pause bumps the
/// revision before the outer publish makes its final check, so the stale snapshot is dropped.
struct ProjectionPublication {
    state: Mutex<ProjectionPublicationState>,
    available: Condvar,
}

struct ProjectionPublicationState {
    holder: Option<std::thread::ThreadId>,
    depth: u32,
}

struct ProjectionPublicationGuard<'a> {
    publication: &'a ProjectionPublication,
}

impl ProjectionPublication {
    fn new() -> Self {
        Self {
            state: Mutex::new(ProjectionPublicationState {
                holder: None,
                depth: 0,
            }),
            available: Condvar::new(),
        }
    }

    fn lock(&self) -> ProjectionPublicationGuard<'_> {
        let thread = std::thread::current().id();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            match state.holder {
                Some(holder) if holder == thread => {
                    state.depth = state.depth.saturating_add(1);
                    return ProjectionPublicationGuard { publication: self };
                }
                Some(_) => {
                    state = self
                        .available
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                None => {
                    state.holder = Some(thread);
                    state.depth = 1;
                    return ProjectionPublicationGuard { publication: self };
                }
            }
        }
    }
}

impl Drop for ProjectionPublicationGuard<'_> {
    fn drop(&mut self) {
        let mut state = self
            .publication
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.depth = state.depth.saturating_sub(1);
        if state.depth == 0 {
            state.holder = None;
            drop(state);
            self.publication.available.notify_one();
        }
    }
}

static NEXT_INCARNATION: AtomicU64 = AtomicU64::new(1);

/// The producer lifetime of one physical Thread instance.
///
/// A Native instance hands in its preparation lifetime so an MCP cancel keeps invalidating the
/// same LSP/tool-binding observers it always did. An ACP member owns an isolated token: its
/// `WorkspaceTools` cancellation is a different fact and must not be coupled either way.
pub(super) struct ProducerLifetime {
    cancellation: CancellationToken,
    thread: Option<Arc<ThreadToolLifetime>>,
}

impl ProducerLifetime {
    pub(super) fn native(lifetime: Arc<ThreadToolLifetime>) -> Self {
        Self {
            cancellation: lifetime.cancellation.child_token(),
            thread: Some(lifetime),
        }
    }

    pub(super) fn instance() -> Self {
        Self {
            cancellation: CancellationToken::new(),
            thread: None,
        }
    }

    fn token(&self) -> &CancellationToken {
        &self.cancellation
    }

    fn cancel(&self) {
        self.cancellation.cancel();
        if let Some(lifetime) = &self.thread {
            lifetime.cancel();
        }
    }
}

/// One physical owner's membership in a logical Thread.
///
/// `thread_id` names the logical Thread, `observation` is the revision lineage every incarnation
/// of that Thread shares, and `producers` is the lifetime only this instance may cancel. Keeping
/// them in one value makes "which Thread" inseparable from "which incarnation" at every
/// construction site, so neither a Native nor an ACP owner can be built against another Thread's
/// lineage.
pub(super) struct OwnerMembership {
    thread_id: String,
    producers: ProducerLifetime,
    observation: Arc<ThreadMcpObservation>,
}

impl OwnerMembership {
    /// A Native instance, whose MCP cancel also invalidates its preparation lifetime.
    pub(super) fn native(
        thread_id: String,
        lifetime: Arc<ThreadToolLifetime>,
        observation: Arc<ThreadMcpObservation>,
    ) -> Self {
        Self {
            thread_id,
            producers: ProducerLifetime::native(lifetime),
            observation,
        }
    }

    /// An ACP member: an isolated producer lifetime on the same logical Thread lineage.
    pub(super) fn instance(thread_id: String, observation: Arc<ThreadMcpObservation>) -> Self {
        Self {
            thread_id,
            producers: ProducerLifetime::instance(),
            observation,
        }
    }
}

pub(crate) struct ThreadMcpOwner {
    /// Non-repeating identity of this physical owner; a replacement never reuses it.
    incarnation: u64,
    pub(in crate::studio) thread_id: String,
    producers: ProducerLifetime,
    /// Monotonic observation lineage of the logical Thread, shared with every successor.
    observation: Arc<ThreadMcpObservation>,
    pub(super) scope: McpScope,
    pub(super) workspace_root: PathBuf,
    remote_binding: Mutex<Option<WorkspaceExecutionBinding>>,
    pub(super) runtime: McpRuntimeHandle,
    servers: Mutex<BTreeMap<String, ResolvedThreadMcpServer>>,
    settings_revision: Mutex<u64>,
    state: Mutex<ThreadMcpStateSnapshot>,
    pub(super) command_lock: Arc<tokio::sync::Mutex<()>>,
    watcher: Mutex<Option<tokio::task::JoinHandle<()>>>,
    preparation: Mutex<Option<McpCloseCompletion>>,
    projection_ready: AtomicBool,
    projection_revision: AtomicU64,
    projection_publication: ProjectionPublication,
    reconcile_requested: tokio::sync::Notify,
    /// Wakes the single catalog installer of the owning physical instance.
    catalog: tokio::sync::watch::Sender<u64>,
    shutdown: Mutex<Option<McpCloseCompletion>>,
}

impl ThreadMcpOwner {
    pub(crate) fn cancel_producers(&self) {
        self.producers.cancel();
    }

    pub(super) fn incarnation(&self) -> u64 {
        self.incarnation
    }

    pub(in crate::studio) fn cancellation(&self) -> &CancellationToken {
        self.producers.token()
    }

    /// Catalog signals keep only the latest value, so a coalesced wake never loses the target.
    pub(in crate::studio) fn catalog_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.catalog.subscribe()
    }

    /// The generation a Program catalog must freeze for a new Turn.
    pub(in crate::studio) async fn catalog_lease(&self) -> Result<McpTurnLease> {
        if self.cancellation().is_cancelled() {
            anyhow::bail!("MCP owner is closing");
        }
        self.runtime
            .acquire_turn_lease()
            .await
            .map_err(|error| anyhow::anyhow!(error))
    }

    /// Whether this physical owner is still the logical Thread's current incarnation.
    pub(in crate::studio) fn is_current_incarnation(&self) -> bool {
        self.observation.is_current(self.incarnation)
    }

    fn announce_catalog(&self) {
        self.catalog.send_modify(|revision| {
            *revision = revision.saturating_add(1);
        });
    }

    pub(super) fn new(
        membership: OwnerMembership,
        scope: McpScope,
        workspace_root: PathBuf,
        remote_binding: Option<WorkspaceExecutionBinding>,
        runtime: McpRuntimeHandle,
        servers: BTreeMap<String, ResolvedThreadMcpServer>,
    ) -> Arc<Self> {
        let OwnerMembership {
            thread_id,
            producers,
            observation,
        } = membership;
        let initial_state = ThreadMcpStateSnapshot {
            thread_id: thread_id.clone(),
            scope: scope.clone(),
            generation: observation.watermark(),
            // The owner exists from here on: an empty `servers` list describes a live member
            // with no configured server, which is a different fact from "no active owner".
            active: true,
            servers: servers
                .values()
                .map(|entry| server_state_from_availability(entry, None, None))
                .collect(),
        };
        let (catalog, _) = tokio::sync::watch::channel(0u64);
        Arc::new(Self {
            incarnation: NEXT_INCARNATION.fetch_add(1, Ordering::Relaxed),
            thread_id,
            producers,
            observation,
            scope,
            workspace_root,
            remote_binding: Mutex::new(remote_binding),
            runtime,
            servers: Mutex::new(servers),
            settings_revision: Mutex::new(0),
            state: Mutex::new(initial_state),
            command_lock: Arc::new(tokio::sync::Mutex::new(())),
            watcher: Mutex::new(None),
            preparation: Mutex::new(None),
            projection_ready: AtomicBool::new(true),
            projection_revision: AtomicU64::new(0),
            projection_publication: ProjectionPublication::new(),
            reconcile_requested: tokio::sync::Notify::new(),
            catalog,
            shutdown: Mutex::new(None),
        })
    }

    fn start_watcher(self: &Arc<Self>, factory: StudioThreadFactory) {
        let mut updates = self.runtime.subscribe();
        let owner = Arc::downgrade(self);
        let handle = tokio::spawn(async move {
            loop {
                let Some(owner) = owner.upgrade() else {
                    break;
                };
                tokio::select! {
                    biased;
                    () = owner.cancellation().cancelled() => break,
                    () = owner.reconcile_requested.notified() => {
                        let result = tokio::select! {
                            biased;
                            () = owner.cancellation().cancelled() => break,
                            result = async {
                                let _command = owner.command_lock.lock().await;
                                factory.ensure_current_mcp_owner(&owner)?;
                                factory.reconcile_mcp_owner(&owner).await
                            } => result,
                        };
                        if result.is_err() {
                            // Configuration/transport details may contain secrets.
                            tracing::warn!(thread_id = %owner.thread_id, "failed to reconcile Thread MCP configuration");
                        }
                    },
                    update = updates.recv() => match update {
                        Ok(()) | Err(RecvError::Lagged(_)) => {
                            owner.update_snapshot(true).await;
                        },
                        Err(RecvError::Closed) => break,
                    },
                }
            }
        });
        *self
            .watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
    }

    fn start_close(self: &Arc<Self>) -> McpCloseCompletion {
        use futures::FutureExt;
        self.producers.cancel();
        {
            let mut slot = self
                .shutdown
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(current) = slot.as_ref()
                && !matches!(current.peek(), Some(Err(_)))
            {
                current.clone()
            } else {
                let owner = self.clone();
                let task = tokio::spawn(async move {
                    let _command = owner.command_lock.lock().await;
                    let watcher = owner
                        .watcher
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                    if let Some(watcher) = watcher {
                        watcher.abort();
                        if let Err(source) = watcher.await
                            && !source.is_cancelled()
                        {
                            return Err(Arc::new(ThreadAssemblyError::Resource {
                                operation: "join MCP watcher",
                                source: Box::new(source),
                            }));
                        }
                    }
                    owner.publish_shutting_down();
                    // Shutdown is the worker's cancellation-and-join boundary. A reconcile
                    // waiter must not be joined first: it can still be awaiting that worker.
                    let stopped =
                        owner.runtime.shutdown().await.map_err(|source| {
                            Arc::new(resource_error("shutdown member MCP", source))
                        });
                    let prepared = owner.finish_preparation().await;
                    stopped?;
                    prepared?;
                    owner.publish_closed();
                    Ok(())
                });
                let completion = async move {
                    task.await.unwrap_or_else(|source| {
                        Err(Arc::new(ThreadAssemblyError::Resource {
                            operation: "join member MCP shutdown",
                            source: Box::new(source),
                        }))
                    })
                }
                .boxed()
                .shared();
                *slot = Some(completion.clone());
                completion
            }
        }
    }

    async fn close(self: &Arc<Self>) -> McpCloseResult {
        self.start_close().await
    }

    fn remote_binding(&self) -> Option<WorkspaceExecutionBinding> {
        self.remote_binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn matches_remote(&self, remote: Option<&WorkspaceExecutionBinding>) -> bool {
        match (self.remote_binding().as_ref(), remote) {
            (None, None) => true,
            (Some(previous), Some(current)) => previous.is_same_binding(current),
            _ => false,
        }
    }

    fn update_resolved(
        &self,
        servers: BTreeMap<String, ResolvedThreadMcpServer>,
        remote: Option<WorkspaceExecutionBinding>,
    ) {
        *self
            .remote_binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = remote;
        self.set_servers(servers);
    }

    fn set_servers(&self, servers: BTreeMap<String, ResolvedThreadMcpServer>) {
        *self
            .servers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = servers;
    }

    fn matches_servers(&self, servers: &BTreeMap<String, ResolvedThreadMcpServer>) -> bool {
        let _state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.projection_ready.load(Ordering::Acquire)
            && *self
                .servers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                == *servers
    }

    fn pause_projection(&self) {
        let _publication = self.projection_publication.lock();
        let _state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.projection_ready.store(false, Ordering::Release);
        self.projection_revision.fetch_add(1, Ordering::AcqRel);
    }

    fn resume_projection(&self) {
        let _publication = self.projection_publication.lock();
        let _state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.projection_ready.store(true, Ordering::Release);
    }

    fn projection_current(&self, revision: u64) -> bool {
        revision == self.projection_revision.load(Ordering::Acquire)
            && self.projection_ready.load(Ordering::Acquire)
            && !self.cancellation().is_cancelled()
    }

    /// Issues the next observation revision for this incarnation.
    ///
    /// The caller holds the projection gate. `false` means this physical owner was replaced, so
    /// its frame must never overwrite the successor's revision.
    fn next_generation(&self, snapshot: &mut ThreadMcpStateSnapshot) -> bool {
        match self.observation.issue(self.incarnation) {
            Some(revision) => {
                snapshot.generation = revision;
                true
            }
            None => false,
        }
    }

    /// Publishes the Thread's first observation after the index bound this incarnation.
    fn publish_initial(&self) {
        let _publication = self.projection_publication.lock();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.next_generation(&mut guard) {
            return;
        }
        guard.servers = self
            .servers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .map(|entry| server_state_from_availability(entry, None, None))
            .collect();
        drop(guard);
        self.observation.notify(&self.thread_id);
        self.announce_catalog();
    }

    async fn finish_preparation(&self) -> McpCloseResult {
        let completion = self
            .preparation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match completion {
            Some(completion) => completion.await,
            None => Ok(()),
        }
    }

    fn preparation_error(&self) -> Result<(), ThreadAssemblyError> {
        use futures::FutureExt;
        let slot = self
            .preparation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(Err(error)) = slot
            .as_ref()
            .and_then(|completion| completion.clone().now_or_never())
        {
            return Err(resource_error(
                "prepare background Thread MCP servers",
                error,
            ));
        }
        Ok(())
    }

    // Called under command_lock, after the previous producer reached its terminal result.
    // The task deliberately does not hold command_lock while the worker prepares a generation:
    // same-config input/step refreshes must keep using the already ready lease.
    fn start_preparation(
        self: &Arc<Self>,
        servers: BTreeMap<String, pl_tool::mcp::config::EffectiveMcpServerConfig>,
        authorization: Option<any_agent::tool::opaque::ToolAuthorization>,
    ) {
        use futures::FutureExt;
        let owner = self.clone();
        let task = tokio::spawn(async move {
            let result = if let Some(authorization) = &authorization {
                if !authorization.is_active() {
                    return Ok(());
                }
                owner
                    .runtime
                    .reconcile_authorized(servers, authorization.clone())
                    .await
            } else {
                owner.runtime.reconcile(servers).await
            };
            if owner.cancellation().is_cancelled() {
                // The close owner awaits runtime.shutdown separately and checks its result.
                return Ok(());
            }
            match result {
                Ok(()) => {
                    owner.refresh_snapshot().await;
                    Ok(())
                }
                Err(error) => {
                    if let Some(auth) = &authorization
                        && !auth.is_active()
                    {
                        return Ok(());
                    }
                    if error.to_string().contains("authorization was revoked") {
                        return Ok(());
                    }
                    // No endpoint, environment, credential, or unredacted connector error.
                    tracing::error!(thread_id = %owner.thread_id, "background Thread MCP preparation failed");
                    Err(Arc::new(resource_error(
                        "prepare background Thread MCP servers",
                        error,
                    )))
                }
            }
        });
        let completion = async move {
            task.await.unwrap_or_else(|source| {
                Err(Arc::new(resource_error(
                    "join background Thread MCP preparation",
                    source,
                )))
            })
        }
        .boxed()
        .shared();
        *self
            .preparation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(completion);
    }

    pub(super) async fn prepare_required(
        self: &Arc<Self>,
        resolved: BTreeMap<String, ResolvedThreadMcpServer>,
        authorization: Option<any_agent::tool::opaque::ToolAuthorization>,
        remote: Option<WorkspaceExecutionBinding>,
        cancellation: &CancellationToken,
    ) -> Result<McpTurnLease, ThreadAssemblyError> {
        let _command = tokio::select! {
            biased;
            () = self.cancellation().cancelled() => return Err(ThreadAssemblyError::Closed),
            () = cancellation.cancelled() => return Err(any_agent::thread::ThreadError::Cancelled.into()),
            guard = self.command_lock.lock() => guard,
        };
        // A refresh may have queued behind the initial required gate. Recheck after acquiring
        // the lock so it cannot turn into a second waiter for the optional background batch.
        if self.matches_servers(&resolved) && self.matches_remote(remote.as_ref()) {
            self.preparation_error()?;
            return self
                .runtime
                .acquire_turn_lease()
                .await
                .map_err(|error| resource_error("acquire current Thread MCP lease", error));
        }
        self.pause_projection();
        // Existing worker APIs intentionally retain an accepted reconcile even if its waiter
        // disappears. Join that producer before publishing/reconciling a changed desired set.
        tokio::select! {
            biased;
            () = self.cancellation().cancelled() => return Err(ThreadAssemblyError::Closed),
            () = cancellation.cancelled() => return Err(any_agent::thread::ThreadError::Cancelled.into()),
            result = self.finish_preparation() => result.map_err(|error| resource_error("finish previous Thread MCP preparation", error))?,
        }
        self.update_resolved(resolved.clone(), remote);
        self.publish_connecting(None);
        let required: BTreeMap<_, _> = resolved
            .iter()
            .filter(|(_, entry)| entry.server.config.enabled && entry.server.config.required)
            .map(|(id, entry)| (id.clone(), entry.server.clone()))
            .collect();
        let prepared = tokio::select! {
            biased;
            () = self.cancellation().cancelled() => return Err(ThreadAssemblyError::Closed),
            () = cancellation.cancelled() => return Err(any_agent::thread::ThreadError::Cancelled.into()),
            result = async {
                if let Some(auth) = &authorization {
                    self.runtime.reconcile_authorized(required.clone(), auth.clone()).await
                } else {
                    self.runtime.reconcile(required.clone()).await
                }
            } => result,
        };
        prepared.map_err(|error| resource_error("prepare required Thread MCP servers", error))?;
        let availability = self.runtime.snapshots().await;
        self.resume_projection();
        self.refresh_snapshot().await;
        for id in required.keys() {
            if !availability
                .get(id)
                .is_some_and(|state| state.availability_kind == McpAvailabilityKind::Available)
            {
                self.pause_projection();
                return Err(resource_error(
                    "prepare required Thread MCP servers",
                    anyhow::anyhow!("required MCP server '{id}' is unavailable"),
                ));
            }
        }
        let lease = self
            .runtime
            .acquire_turn_lease()
            .await
            .map_err(|error| resource_error("acquire required Thread MCP lease", error))?;
        let effective = resolved
            .into_iter()
            .map(|(id, entry)| (id, entry.server))
            .collect();
        if effective != required {
            self.start_preparation(effective, authorization);
        }
        Ok(lease)
    }

    fn mark_settings_revision(&self, revision: u64) {
        *self
            .settings_revision
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = revision;
    }

    fn request_settings_reconcile(&self, revision: u64) {
        if *self
            .settings_revision
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            != revision
        {
            self.reconcile_requested.notify_one();
        }
    }

    fn read_snapshot(&self) -> ThreadMcpStateSnapshot {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn publish_connecting(&self, server_id: Option<&str>) {
        let _publication = self.projection_publication.lock();
        let servers = self
            .servers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let previous = self.read_snapshot();
        let next_servers: Vec<ThreadMcpServerState> = servers
            .values()
            .map(|entry| {
                if server_id.is_some_and(|id| entry.id != id)
                    && let Some(previous) =
                        previous.servers.iter().find(|server| server.id == entry.id)
                {
                    return previous.clone();
                }
                let override_connecting = match server_id {
                    Some(id) => entry.id == id,
                    None => entry.server.config.enabled,
                };
                server_state_from_availability(
                    entry,
                    None,
                    override_connecting.then_some(ThreadMcpLifecycleKind::Connecting),
                )
            })
            .collect();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.next_generation(&mut guard) {
            return;
        }
        guard.servers = next_servers;
        drop(guard);
        self.observation.notify(&self.thread_id);
        self.announce_catalog();
    }

    fn publish_shutting_down(&self) {
        let _publication = self.projection_publication.lock();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for server in &mut guard.servers {
            server.lifecycle = ThreadMcpLifecycleKind::ShuttingDown;
        }
        if !self.next_generation(&mut guard) {
            return;
        }
        drop(guard);
        self.observation.notify(&self.thread_id);
        self.announce_catalog();
    }

    fn publish_closed(&self) {
        let _publication = self.projection_publication.lock();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.servers.clear();
        // This incarnation is on its way out; the frame states that no owner is active rather
        // than describing a live member with zero servers.
        guard.active = false;
        if !self.next_generation(&mut guard) {
            return;
        }
        drop(guard);
        self.observation.notify(&self.thread_id);
        self.announce_catalog();
    }

    fn publish_reconnect_failure(&self, server_id: Option<&str>) {
        let _publication = self.projection_publication.lock();
        let servers = self
            .servers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.next_generation(&mut guard) {
            return;
        }
        guard.servers = servers
            .values()
            .map(|entry| {
                if server_id.is_some_and(|id| entry.id != id)
                    && let Some(previous) =
                        guard.servers.iter().find(|server| server.id == entry.id)
                {
                    return previous.clone();
                }
                server_state_from_availability(
                    entry,
                    None,
                    Some(ThreadMcpLifecycleKind::Unavailable),
                )
            })
            .collect();
        drop(guard);
        self.observation.notify(&self.thread_id);
        self.announce_catalog();
    }

    async fn refresh_snapshot(&self) {
        self.update_snapshot(false).await;
    }

    async fn update_snapshot(&self, runtime_changed: bool) {
        let revision = self.projection_revision.load(Ordering::Acquire);
        if !self.projection_ready.load(Ordering::Acquire) || self.cancellation().is_cancelled() {
            return;
        }
        let availabilities = self.runtime.snapshots().await;
        let servers = self
            .servers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let next_servers: Vec<ThreadMcpServerState> = servers
            .values()
            .map(|entry| {
                let availability = availabilities.get(&entry.id);
                server_state_from_availability(entry, availability, None)
            })
            .collect();
        let _publication = self.projection_publication.lock();
        // A pause can invalidate this cut while the runtime is reading it, even if projection
        // was already resumed before publication acquired the gate.
        if !self.projection_current(revision) {
            return;
        }
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.projection_current(revision) {
            return;
        }
        // A definition/schema change can keep both tool count and availability unchanged.
        // Still wake the original hot-catalog installer for a published runtime update.
        if runtime_changed || guard.servers != next_servers {
            if !self.next_generation(&mut guard) {
                return;
            }
            guard.servers = next_servers;
            drop(guard);
            self.observation.notify(&self.thread_id);
            self.announce_catalog();
        }
    }
}

#[cfg(test)]
pub(super) fn standalone_mcp_owner(
    thread_id: String,
    producers: ProducerLifetime,
    scope: McpScope,
    workspace_root: PathBuf,
    remote_binding: Option<WorkspaceExecutionBinding>,
    runtime: McpRuntimeHandle,
    servers: BTreeMap<String, ResolvedThreadMcpServer>,
) -> Arc<ThreadMcpOwner> {
    // Narrow fixtures exercise the owner in isolation; production owners are always bound by
    // StudioThreadFactory::publish_mcp_owner before their first frame.
    let observation = ThreadMcpObservation::new(pl_bus::Bus::new());
    let owner = ThreadMcpOwner::new(
        OwnerMembership {
            thread_id,
            producers,
            observation: observation.clone(),
        },
        scope,
        workspace_root,
        remote_binding,
        runtime,
        servers,
    );
    observation.bind(&owner);
    owner
}

fn server_state_from_availability(
    entry: &ResolvedThreadMcpServer,
    availability: Option<&McpAvailabilitySnapshot>,
    override_lifecycle: Option<ThreadMcpLifecycleKind>,
) -> ThreadMcpServerState {
    let lifecycle = override_lifecycle.unwrap_or(match availability {
        Some(snapshot) => match snapshot.availability_kind {
            McpAvailabilityKind::Checking => ThreadMcpLifecycleKind::Connecting,
            McpAvailabilityKind::Available => ThreadMcpLifecycleKind::Available,
            McpAvailabilityKind::Unavailable
            | McpAvailabilityKind::Disabled
            | McpAvailabilityKind::MissingCredential => ThreadMcpLifecycleKind::Unavailable,
        },
        None if !entry.server.config.enabled
            || entry.server.status_kind
                == pl_tool::mcp::config::McpServerStatusKind::MissingCredential =>
        {
            ThreadMcpLifecycleKind::Unavailable
        }
        None => ThreadMcpLifecycleKind::Connecting,
    });
    ThreadMcpServerState {
        id: entry.id.clone(),
        effective_source: entry.effective_source,
        execution_location: entry.execution_location.clone(),
        transport: entry.server.config.transport.as_str().to_owned(),
        endpoint_summary: entry.server.config.endpoint_summary(),
        built_in: entry.built_in,
        lifecycle,
        tool_count: availability.and_then(|snapshot| snapshot.tool_count),
        message: availability.and_then(|snapshot| snapshot.availability_message.clone()),
        last_checked_at: availability.and_then(|snapshot| snapshot.last_checked_at),
    }
}

impl StudioThreadFactory {
    pub(crate) fn observe_thread_mcp(
        &self,
        thread_id: String,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::ThreadMcpStateSnapshot>> {
        validate_scope(&thread_id, "thread_id")?;
        let signal = self.subscribe_thread_mcp(thread_id.clone());
        let owner = self.clone();
        Ok(LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                let (owner, thread_id) = (owner.clone(), thread_id.clone());
                async move {
                    owner
                        .read_thread_mcp(&thread_id)
                        .await
                        .map(Some)
                        .map_err(crate::studio_error_from_anyhow)
                }
            },
            |value| value.generation,
        ))
    }

    pub(in crate::studio) fn subscribe_thread_mcp_catalog(
        &self,
        thread_id: &str,
    ) -> Option<tokio::sync::watch::Receiver<u64>> {
        Some(self.mcp_owner(thread_id)?.runtime.subscribe_tool_catalog())
    }

    pub(super) async fn prepare_thread_mcp(
        &self,
        request: ThreadMcpPreparation<'_>,
    ) -> Result<McpTurnLease, ThreadAssemblyError> {
        let ThreadMcpPreparation {
            thread_id,
            lifetime,
            project,
            workspace,
            remote,
            preparation,
            cancellation,
        } = request;
        let settings_revision = self
            .services
            .config_runtime
            .read()
            .map_err(|error| resource_error("read MCP settings revision", error))?
            .revision;
        let scope = match &project.ssh_alias {
            Some(alias) => McpScope::Ssh {
                ssh_alias: alias.clone(),
            },
            None => McpScope::Host,
        };
        let remote_binding = remote.map(|host| host.commands().binding());
        let resolved = self
            .services
            .config_runtime
            .resolve_thread_mcp_snapshot(
                &scope,
                workspace.root(),
                self.services.store.paths().home(),
                remote_binding.clone(),
            )
            .map_err(|error| resource_error("resolve Thread MCP servers", error))?;
        match preparation {
            CatalogPreparation::Initial => {
                self.shutdown_thread_mcp(thread_id)
                    .await
                    .map_err(|error| resource_error("close previous member MCP", error))?;
                let resources = self
                    .resource_scope(thread_id)
                    .ok_or(ThreadAssemblyError::Closed)?;
                let owner = ThreadMcpOwner::new(
                    OwnerMembership::native(
                        thread_id.to_owned(),
                        lifetime.clone(),
                        self.mcp_index.observation(thread_id),
                    ),
                    scope,
                    workspace.root().to_path_buf(),
                    remote_binding.clone(),
                    McpRuntime::new(self.services.mcp_connector.clone()).handle(),
                    resolved.servers.clone(),
                );
                self.publish_mcp_owner(&owner, &resources.mcp, settings_revision);

                match owner
                    .prepare_required(
                        resolved.servers,
                        Some(resolved.authorization.clone()),
                        remote_binding,
                        cancellation,
                    )
                    .await
                {
                    Ok(lease) => {
                        self.ensure_mcp_authorization(&owner, &resolved.authorization)
                            .map_err(|error| {
                                resource_error("check Thread MCP authorization", error)
                            })?;
                        Ok(lease)
                    }
                    Err(setup) => {
                        if let Err(cleanup) = self.shutdown_thread_mcp(thread_id).await {
                            return Err(ThreadAssemblyError::Cleanup {
                                id: thread_id.into(),
                                setup: Box::new(setup),
                                cleanup: Box::new(resource_error(
                                    "close failed member MCP",
                                    cleanup,
                                )),
                            });
                        }
                        Err(setup)
                    }
                }
            }
            CatalogPreparation::Refresh { .. } => {
                let existing = self.mcp_owner(thread_id);
                let owner = match existing {
                    Some(owner) => {
                        owner.request_settings_reconcile(settings_revision);
                        // Desired inputs are adopted under command_lock in prepare_required.
                        // Updating them here can make an in-flight reconnect mistake the
                        // old worker generation for the newly committed configuration.
                        owner
                    }
                    None => {
                        let resources = self
                            .resource_scope(thread_id)
                            .ok_or(ThreadAssemblyError::Closed)?;
                        let owner = ThreadMcpOwner::new(
                            OwnerMembership::native(
                                thread_id.to_owned(),
                                lifetime.clone(),
                                self.mcp_index.observation(thread_id),
                            ),
                            scope,
                            workspace.root().to_path_buf(),
                            remote_binding.clone(),
                            McpRuntime::new(self.services.mcp_connector.clone()).handle(),
                            resolved.servers.clone(),
                        );
                        self.publish_mcp_owner(&owner, &resources.mcp, settings_revision);
                        owner
                    }
                };
                if owner.cancellation().is_cancelled() || cancellation.is_cancelled() {
                    return Err(any_agent::thread::ThreadError::Cancelled.into());
                }
                if owner.matches_servers(&resolved.servers)
                    && owner.matches_remote(remote_binding.as_ref())
                {
                    owner.preparation_error()?;
                    let lease = self
                        .acquire_mcp_owner_lease(&owner)
                        .await
                        .map_err(|error| {
                            resource_error("acquire refreshed Thread MCP lease", error)
                        })?;
                    tracing::debug!(target: "thread_preparation", thread_id,
                        stage = "mcp_current_lease", tools = lease.tools().len(), "completed");
                    return Ok(lease);
                }
                match owner
                    .prepare_required(
                        resolved.servers,
                        Some(resolved.authorization.clone()),
                        remote_binding,
                        cancellation,
                    )
                    .await
                {
                    Ok(lease) => {
                        self.ensure_mcp_authorization(&owner, &resolved.authorization)
                            .map_err(|error| {
                                resource_error("check Thread MCP authorization", error)
                            })?;
                        Ok(lease)
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    pub(crate) fn subscribe_thread_mcp(
        &self,
        thread_id: String,
    ) -> pl_bus::Subscription<(), pl_bus::Signal> {
        self.mcp_index.subscribe(thread_id)
    }

    pub(crate) async fn read_thread_mcp(&self, thread_id: &str) -> Result<ThreadMcpStateSnapshot> {
        if let Some(owner) = self.mcp_owner(thread_id) {
            return Ok(owner.read_snapshot());
        }
        let member = self.directory_member(thread_id)?;
        let project = self.project_record(&member.session.workspace_id).await?;
        // An owner can be indexed and publish its first frame while the project record is
        // loading. Resolving the owner together with the watermark after that await keeps a cold
        // baseline from claiming "no active owner" on a revision the new owner already used, and
        // an owner that exists is never reported as inactive just because this read is cold.
        let (owner, watermark) = self.mcp_index.owner_or_watermark(thread_id);
        if let Some(owner) = owner {
            return Ok(owner.read_snapshot());
        }
        let scope = match project.ssh_alias {
            Some(ssh_alias) => McpScope::Ssh { ssh_alias },
            None => McpScope::Host,
        };
        Ok(ThreadMcpStateSnapshot {
            thread_id: thread_id.to_owned(),
            scope,
            // A cold Thread reports the logical observation watermark, so a Client that keeps
            // its per-Thread revision across a reopen never accepts a lower frame afterwards.
            generation: watermark,
            // No owner is registered for this Thread: cold, never started, closed, or the member
            // was never eligible. Consumers must not read the empty list as "zero servers".
            active: false,
            servers: Vec::new(),
        })
    }

    pub async fn reconnect_thread_mcp(
        &self,
        thread_id: &str,
        server_id: Option<&str>,
    ) -> Result<ThreadMcpStateSnapshot> {
        let owner = self.mcp_owner(thread_id).ok_or_else(|| {
            crate::StudioError::invalid_argument(format!("Thread '{thread_id}' is not active"))
        })?;
        let (_, _, state) = self
            .reconnect_mcp_for_owner(&owner, server_id, CancellationToken::new())
            .await?;
        Ok(state)
    }

    /// Both UI and model reconnect use this physical owner and the same command boundary.
    pub(super) async fn reconnect_mcp_for_owner(
        &self,
        owner: &Arc<ThreadMcpOwner>,
        server_id: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<(u64, u64, ThreadMcpStateSnapshot)> {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                // The worker still owns any command already accepted. Let the existing
                // owner reconcile its eventual result; never replay a tool invocation.
                owner.reconcile_requested.notify_one();
                anyhow::bail!("MCP reconnect was cancelled")
            },
            () = owner.cancellation().cancelled() => anyhow::bail!("MCP owner is closing"),
            result = async {
                let _command = owner.command_lock.lock().await;
                self.ensure_current_mcp_owner(owner)?;
                // Reject before fencing projection, joining preparation, or sending a reset.
                let resolved = self.resolve_mcp_owner_snapshot(owner)?;
                if let Some(target_id) = server_id {
                    let target = resolved.servers.get(target_id).ok_or_else(|| {
                        crate::StudioError::invalid_argument(format!(
                            "MCP server '{target_id}' is not enabled in Thread '{}'",
                            owner.thread_id
                        ))
                    })?;
                    anyhow::ensure!(
                        target.server.status_kind != pl_tool::mcp::config::McpServerStatusKind::MissingCredential,
                        "MCP server '{target_id}' is missing credentials"
                    );
                }
                let reset = match server_id {
                    Some(id) => McpResetScope::Server { server_id: id.to_owned() },
                    None => McpResetScope::All,
                };
                self.apply_mcp_snapshot(owner, &resolved, Some(reset)).await?;
                let lease = self.acquire_mcp_owner_lease(owner).await?;
                self.ensure_mcp_authorization(owner, &resolved.authorization)?;
                Ok((resolved.catalog_revision, lease.generation().0, owner.read_snapshot()))
            } => result,
        }
    }

    pub(crate) async fn reconcile_open_threads_for_scopes(&self, scopes: &[McpScope]) {
        let owners = self
            .mcp_index
            .owners()
            .into_iter()
            .filter(|owner| scopes.contains(&owner.scope))
            .collect::<Vec<_>>();
        for owner in owners {
            if let Some(scope) = self.resource_scope(&owner.thread_id) {
                scope.authorization_changed();
            }
            // Coalesced, owner-managed work: saving configuration never waits on another
            // Thread's command lock, handshake or tools/list.
            owner.reconcile_requested.notify_one();
        }
    }

    fn ensure_current_mcp_owner(&self, owner: &Arc<ThreadMcpOwner>) -> Result<()> {
        anyhow::ensure!(
            !owner.cancellation().is_cancelled()
                && self
                    .mcp_owner(&owner.thread_id)
                    .is_some_and(|current| Arc::ptr_eq(&current, owner)),
            "MCP owner is no longer active"
        );
        Ok(())
    }

    pub(super) fn ensure_mcp_authorization(
        &self,
        owner: &Arc<ThreadMcpOwner>,
        authorization: &any_agent::tool::opaque::ToolAuthorization,
    ) -> Result<()> {
        self.ensure_current_mcp_owner(owner)?;
        if !authorization.is_active() {
            owner.reconcile_requested.notify_one();
            anyhow::bail!("MCP configuration changed; the refresh was superseded");
        }
        Ok(())
    }

    /// Program tools that operate one physical owner's own MCP configuration.
    ///
    /// Native and ACP catalogs install the same pair, so neither backend can drift into a second
    /// maintenance surface that reaches another Thread's owner.
    pub(in crate::studio) fn mcp_maintenance_registrations(
        &self,
        owner: &Arc<ThreadMcpOwner>,
    ) -> Result<Vec<any_agent::tool::opaque::Registration>, ThreadAssemblyError> {
        Ok(vec![
            super::mcp_refresh_tool::registration(self.clone(), owner)?,
            super::mcp_reconnect_tool::registration(self.clone(), owner)?,
        ])
    }

    async fn acquire_mcp_owner_lease(&self, owner: &Arc<ThreadMcpOwner>) -> Result<McpTurnLease> {
        self.ensure_current_mcp_owner(owner)?;
        let lease = match owner.runtime.acquire_turn_lease().await {
            Ok(lease) => lease,
            Err(error) => {
                self.ensure_current_mcp_owner(owner)?;
                owner.reconcile_requested.notify_one();
                return Err(error.into());
            }
        };
        self.ensure_mcp_authorization(owner, &lease.authorization())?;
        Ok(lease)
    }

    fn resolve_mcp_owner_snapshot(
        &self,
        owner: &Arc<ThreadMcpOwner>,
    ) -> Result<ResolvedThreadMcpSnapshot> {
        self.services
            .config_runtime
            .resolve_thread_mcp_snapshot(
                &owner.scope,
                &owner.workspace_root,
                self.services.store.paths().home(),
                owner.remote_binding(),
            )
            .map_err(|_| anyhow::anyhow!("failed to resolve Thread MCP configuration"))
    }

    /// The command lock serializes snapshot publication with discovery and reconnect.
    async fn apply_mcp_snapshot(
        &self,
        owner: &Arc<ThreadMcpOwner>,
        resolved: &ResolvedThreadMcpSnapshot,
        reset: Option<McpResetScope>,
    ) -> Result<()> {
        self.ensure_mcp_authorization(owner, &resolved.authorization)?;
        let configuration_changed = !owner.matches_servers(&resolved.servers);
        owner.pause_projection();
        tokio::select! {
            biased;
            () = owner.cancellation().cancelled() => anyhow::bail!("member MCP is closing"),
            result = owner.finish_preparation() => result.map_err(|error| resource_error("finish previous Thread MCP preparation", error))?,
        }
        self.ensure_mcp_authorization(owner, &resolved.authorization)?;
        owner.set_servers(resolved.servers.clone());
        let effective = resolved
            .servers
            .iter()
            .map(|(id, entry)| (id.clone(), entry.server.clone()))
            .collect();
        let authorization = resolved.authorization.clone();
        if let Some(reset) = reset {
            let target = match &reset {
                McpResetScope::Server { server_id } => Some(server_id.clone()),
                McpResetScope::All => None,
            };
            owner.publish_connecting(target.as_deref());
            let result = owner
                .runtime
                .reset_authorized(reset, effective, authorization)
                .await;
            self.ensure_mcp_authorization(owner, &resolved.authorization)?;
            if let Err(source) = result {
                owner.publish_reconnect_failure(target.as_deref());
                if !configuration_changed {
                    // Unchanged peer definitions still describe the retained generation.
                    owner.resume_projection();
                }
                return Err(anyhow::Error::new(source)
                    .context("MCP reconnect failed; the target remains unavailable"));
            }
            owner.resume_projection();
            owner.update_snapshot(true).await;
        } else {
            let result = owner
                .runtime
                .reconcile_authorized(effective, authorization)
                .await;
            // A superseded update schedules reconciliation through the same owner.
            self.ensure_mcp_authorization(owner, &resolved.authorization)?;
            result?;
            owner.resume_projection();
            owner.refresh_snapshot().await;
        }
        self.ensure_mcp_authorization(owner, &resolved.authorization)
    }

    /// The caller holds command_lock and owns cancellation/closing selection.
    async fn reconcile_mcp_owner(
        &self,
        owner: &Arc<ThreadMcpOwner>,
    ) -> Result<ResolvedThreadMcpSnapshot> {
        let settings_revision = self
            .services
            .config_runtime
            .read()
            .map_err(|_| anyhow::anyhow!("failed to read MCP settings revision"))?
            .revision;
        let resolved = self.resolve_mcp_owner_snapshot(owner)?;
        self.apply_mcp_snapshot(owner, &resolved, None).await?;
        owner.mark_settings_revision(settings_revision);
        Ok(resolved)
    }

    pub(super) async fn refresh_mcp_for_owner(
        &self,
        owner: &Arc<ThreadMcpOwner>,
        cancellation: CancellationToken,
    ) -> Result<ThreadMcpRefreshReceipt> {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => anyhow::bail!("MCP refresh was cancelled"),
            () = owner.cancellation().cancelled() => anyhow::bail!("MCP owner is closing"),
            result = async {
                let _command = owner.command_lock.lock().await;
                self.ensure_current_mcp_owner(owner)?;
                self.services.config_runtime
                    .reload_thread_mcp_catalog(&owner.scope)
                    .map_err(|_| anyhow::anyhow!("failed to reload Thread MCP configuration"))?;
                let resolved = self.reconcile_mcp_owner(owner).await?;
                let discovery = owner.runtime.refresh_tools().await;
                self.ensure_mcp_authorization(owner, &resolved.authorization)?;
                let discovery = discovery?;
                // Explicit discovery also refreshes the panel after an unchanged result.
                // Live tool registration observes the MCP worker's committed catalog.
                owner.update_snapshot(true).await;
                self.ensure_mcp_authorization(owner, &resolved.authorization)?;
                // A changed catalog is eligible for installation at the next bundle boundary.
                Ok(ThreadMcpRefreshReceipt {
                    scope: owner.scope.clone(),
                    catalog_revision: resolved.catalog_revision,
                    discovery,
                    state: owner.read_snapshot(),
                    tool_catalog: McpToolCatalogStatus::RefreshScheduled,
                })
            } => result,
        }
    }

    pub(super) fn mcp_owner(&self, id: &str) -> Option<Arc<ThreadMcpOwner>> {
        self.mcp_index.current(id)
    }

    pub(crate) fn request_member_mcp_shutdown(&self) {
        // Native and ACP members share one index: app shutdown cancels every open owner's
        // producers before the individual close paths reach their own join.
        for owner in self.mcp_index.owners() {
            // The original owner retains the shared completion. Starting its owned task
            // early ensures synchronous caller progress while multiple members close.
            drop(owner.start_close());
        }
    }

    pub(crate) async fn shutdown_scope_mcp(
        &self,
        scope: &Arc<crate::session::NativeResources>,
    ) -> Result<()> {
        let Some(owner) = scope.mcp.current() else {
            return Ok(());
        };
        self.close_mcp_owner(&owner).await?;
        scope.mcp.remove(&owner);
        Ok(())
    }

    /// Closes one physical owner and retires exactly that incarnation from the index.
    pub(crate) async fn close_mcp_owner(&self, owner: &Arc<ThreadMcpOwner>) -> Result<()> {
        owner
            .close()
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "close member MCP",
                source: Box::new(source),
            })?;
        self.mcp_index.remove(owner);
        Ok(())
    }

    /// Creates, indexes, starts and publishes one physical owner before its first handshake.
    pub(super) fn publish_mcp_owner(
        &self,
        owner: &Arc<ThreadMcpOwner>,
        slot: &ThreadMcpSlot,
        settings_revision: u64,
    ) {
        owner.mark_settings_revision(settings_revision);
        owner.pause_projection();
        // Bind the incarnation before the first frame: a reopen must start above the previous
        // owner's last published revision, and the slot keeps cleanup responsibility.
        self.mcp_index.register(owner);
        slot.attach(owner);
        owner.start_watcher(self.clone());
        owner.publish_initial();
    }

    pub(crate) async fn shutdown_thread_mcp(&self, id: &str) -> Result<()> {
        let Some(owner) = self.mcp_index.current(id) else {
            return Ok(());
        };
        self.close_mcp_owner(&owner).await?;
        if let Some(scope) = self.resource_scope(id) {
            scope.mcp.remove(&owner);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
pub(crate) mod tests;
