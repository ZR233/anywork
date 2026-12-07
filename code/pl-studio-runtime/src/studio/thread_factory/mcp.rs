//! Per-Thread `McpRuntime` ownership, `ThreadMcpStateSnapshot` projection, and lifecycle management.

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
use crate::studio::{ProductEventBus, WorkspaceRecord};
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
                            owner.update_snapshot(&factory.services.product_events, true).await;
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

    fn start_close(self: &Arc<Self>, events: &ProductEventBus) -> McpCloseCompletion {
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
                let events = events.clone();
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
                    owner.publish_shutting_down(&events);
                    // Shutdown is the worker's cancellation-and-join boundary. A reconcile
                    // waiter must not be joined first: it can still be awaiting that worker.
                    let stopped =
                        owner.runtime.shutdown().await.map_err(|source| {
                            Arc::new(resource_error("shutdown member MCP", source))
                        });
                    let prepared = owner.finish_preparation().await;
                    stopped?;
                    prepared?;
                    owner.publish_closed(&events);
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

    async fn close(self: &Arc<Self>, events: &ProductEventBus) -> McpCloseResult {
        self.start_close(events).await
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
    fn emit_initial(&self, product_events: &ProductEventBus) {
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
        let snapshot = guard.clone();
        drop(guard);
        self.publish_changed(product_events, &snapshot);
        self.announce_catalog();
    }

    fn publish_changed(&self, events: &ProductEventBus, snapshot: &ThreadMcpStateSnapshot) {
        events.emit_observed(
            &crate::StudioProductTopic::ThreadMcp {
                thread_id: self.thread_id.clone(),
            },
            || crate::StudioProductEventKind::ThreadMcpStateChanged(snapshot.clone()),
        );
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
        events: ProductEventBus,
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
                    owner.refresh_snapshot(&events).await;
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
        events: &ProductEventBus,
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
        self.publish_connecting(None, events);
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
        self.refresh_snapshot(events).await;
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
            self.start_preparation(effective, authorization, events.clone());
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

    fn publish_connecting(&self, server_id: Option<&str>, product_events: &ProductEventBus) {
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
        let snapshot = guard.clone();
        drop(guard);
        self.publish_changed(product_events, &snapshot);
        self.announce_catalog();
    }

    fn publish_shutting_down(&self, product_events: &ProductEventBus) {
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
        let snapshot = guard.clone();
        drop(guard);
        self.publish_changed(product_events, &snapshot);
        self.announce_catalog();
    }

    fn publish_closed(&self, product_events: &ProductEventBus) {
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
        let snapshot = guard.clone();
        drop(guard);
        self.publish_changed(product_events, &snapshot);
        self.announce_catalog();
    }

    fn publish_reconnect_failure(&self, server_id: Option<&str>, product_events: &ProductEventBus) {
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
        let snapshot = guard.clone();
        drop(guard);
        self.publish_changed(product_events, &snapshot);
        self.announce_catalog();
    }

    async fn refresh_snapshot(&self, product_events: &ProductEventBus) {
        self.update_snapshot(product_events, false).await;
    }

    async fn update_snapshot(&self, product_events: &ProductEventBus, runtime_changed: bool) {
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
            let snapshot = guard.clone();
            drop(guard);
            self.publish_changed(product_events, &snapshot);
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
    let observation = ThreadMcpObservation::new();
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
                        &self.services.product_events,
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
                        &self.services.product_events,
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
        let events = &self.services.product_events;
        if let Some(reset) = reset {
            let target = match &reset {
                McpResetScope::Server { server_id } => Some(server_id.clone()),
                McpResetScope::All => None,
            };
            owner.publish_connecting(target.as_deref(), events);
            let result = owner
                .runtime
                .reset_authorized(reset, effective, authorization)
                .await;
            self.ensure_mcp_authorization(owner, &resolved.authorization)?;
            if let Err(source) = result {
                owner.publish_reconnect_failure(target.as_deref(), events);
                if !configuration_changed {
                    // Unchanged peer definitions still describe the retained generation.
                    owner.resume_projection();
                }
                return Err(anyhow::Error::new(source)
                    .context("MCP reconnect failed; the target remains unavailable"));
            }
            owner.resume_projection();
            owner.update_snapshot(events, true).await;
        } else {
            let result = owner
                .runtime
                .reconcile_authorized(effective, authorization)
                .await;
            // A superseded update schedules reconciliation through the same owner.
            self.ensure_mcp_authorization(owner, &resolved.authorization)?;
            result?;
            owner.resume_projection();
            owner.refresh_snapshot(events).await;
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
                owner.update_snapshot(&self.services.product_events, true).await;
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
            drop(owner.start_close(&self.services.product_events));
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
            .close(&self.services.product_events)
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
        owner.emit_initial(&self.services.product_events);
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
mod refresh_tests {
    //! Narrow owner/lifecycle proofs complement the real model/Thread integration test.
    use super::*;
    use crate::session::NativeResources;
    use crate::studio::StudioStore;
    use crate::test_support::storage::close_factory;
    use std::time::Duration;

    fn owner(
        factory: &StudioThreadFactory,
        resources: &Arc<NativeResources>,
        id: &str,
        scope: McpScope,
        root: &std::path::Path,
    ) -> Result<Arc<ThreadMcpOwner>> {
        factory.bind_resource_scope(id, resources)?;
        let connector = factory.services.mcp_connector.clone();
        let runtime = McpRuntime::new(connector);
        let owner = ThreadMcpOwner::new(
            OwnerMembership::native(
                id.into(),
                Arc::new(ThreadToolLifetime::default()),
                factory.mcp_index.observation(id),
            ),
            scope,
            root.into(),
            None,
            runtime.handle(),
            BTreeMap::new(),
        );
        factory.mcp_index.register(&owner);
        resources.mcp.attach(&owner);
        Ok(owner)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pause_discards_an_in_flight_snapshot_even_after_resume() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let fixture = close_factory(&store)?;
        let resources = Arc::new(NativeResources::default());
        let owner = owner(
            &fixture.factory,
            &resources,
            "projection-pause",
            McpScope::Host,
            temp.path(),
        )?;
        let product_events = &fixture.factory.services.product_events;
        let mut events = product_events.subscribe_topic(&crate::StudioProductTopic::ThreadMcp {
            thread_id: owner.thread_id.clone(),
        });
        let generation = owner.read_snapshot().generation;
        let refresh = owner.update_snapshot(product_events, true);
        tokio::pin!(refresh);
        // The current-thread runtime cannot poll the MCP worker while this poll captures the
        // revision and sends its snapshot request. The reply is the real async boundary.
        assert!(
            futures::poll!(&mut refresh).is_pending(),
            "refresh must wait for its snapshot reply"
        );
        owner.pause_projection();
        owner.resume_projection();
        tokio::time::timeout(Duration::from_secs(2), refresh).await?;
        assert_eq!(owner.read_snapshot().generation, generation);
        assert!(matches!(
            events.try_recv(),
            Err(crate::ProductTopicTryRecvError::Empty)
        ));

        tokio::time::timeout(
            Duration::from_secs(2),
            owner.update_snapshot(product_events, true),
        )
        .await?;
        let crate::StudioProductEventKind::ThreadMcpStateChanged(snapshot) =
            events.try_recv()?.kind
        else {
            anyhow::bail!("expected a fresh Thread MCP state event");
        };
        assert_eq!(snapshot.thread_id, owner.thread_id);
        assert_eq!(snapshot.generation, generation + 1);
        assert_eq!(owner.read_snapshot().generation, snapshot.generation);
        fixture.factory.shutdown_scope_mcp(&resources).await?;
        Ok(())
    }

    #[tokio::test]
    async fn refresh_rejects_replaced_owner_and_cancellation_releases_command_lock() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let fixture = close_factory(&store)?;
        let factory = &fixture.factory;
        let resources = Arc::new(NativeResources::default());
        let old = owner(factory, &resources, "same-id", McpScope::Host, temp.path())?;
        let current = owner(factory, &resources, "same-id", McpScope::Host, temp.path())?;
        assert!(
            factory
                .refresh_mcp_for_owner(&old, CancellationToken::new())
                .await
                .is_err()
        );
        assert!(current.runtime.snapshots().await.is_empty());

        let command = current.command_lock.lock().await;
        tokio::time::timeout(
            Duration::from_secs(2),
            factory.reconcile_open_threads_for_scopes(&[McpScope::Host]),
        )
        .await?;
        let cancellation = CancellationToken::new();
        let refresh = factory.refresh_mcp_for_owner(&current, cancellation.clone());
        tokio::pin!(refresh);
        assert!(futures::poll!(&mut refresh).is_pending());
        cancellation.cancel();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), &mut refresh)
                .await?
                .is_err()
        );
        drop(command);

        fixture.config.create_mcp_document(&crate::CreateMcpDocumentRequest {
        scope: McpScope::Host,
        id: "slow".into(),
        raw_toml: "schema_version = 1\nid = 'slow'\nkind = 'server'\nenabled = true\ntransport = 'stdio'\ncommand = 'python3'\nargs = ['-c', 'import time; time.sleep(60)']\nstartup_timeout_secs = 30\n".into(),
    })?;
        // Refresh now owns the lock while its accepted runtime command is pending.
        // Closing must cancel it before trying to acquire that same lock.
        let refresh = factory.refresh_mcp_for_owner(&current, CancellationToken::new());
        tokio::pin!(refresh);
        assert!(futures::poll!(&mut refresh).is_pending());
        assert!(current.command_lock.try_lock().is_err());
        let closing = current.close(&fixture.events);
        tokio::pin!(closing);
        assert!(futures::poll!(&mut closing).is_pending());
        assert!(
            tokio::time::timeout(Duration::from_secs(2), &mut refresh)
                .await?
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(2), closing).await??;
        assert!(
            factory
                .refresh_mcp_for_owner(&current, CancellationToken::new())
                .await
                .is_err()
        );
        old.close(&fixture.events).await?;
        Ok(())
    }

    #[tokio::test]
    async fn ssh_refresh_reloads_host_inheritance_without_commanding_unrelated_owners() -> Result<()>
    {
        use crate::config::ConfigPaths;
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let fixture = close_factory(&store)?;
        let factory = &fixture.factory;
        let ssh_scope = McpScope::Ssh {
            ssh_alias: "selected".into(),
        };
        let other_scope = McpScope::Ssh {
            ssh_alias: "other".into(),
        };
        let ssh_resources = Arc::new(NativeResources::default());
        let host_resources = Arc::new(NativeResources::default());
        let other_resources = Arc::new(NativeResources::default());
        let ssh = owner(
            factory,
            &ssh_resources,
            "ssh",
            ssh_scope.clone(),
            temp.path(),
        )?;
        let host = owner(
            factory,
            &host_resources,
            "host",
            McpScope::Host,
            temp.path(),
        )?;
        let other = owner(
            factory,
            &other_resources,
            "other",
            other_scope.clone(),
            temp.path(),
        )?;
        let before = fixture.config.mcp_catalog_snapshot(&ssh_scope)?;
        let other_before = fixture.config.mcp_catalog_snapshot(&other_scope)?;
        let host_state = host.read_snapshot();
        let other_state = other.read_snapshot();
        let paths = ConfigPaths::from_config_dir(store.paths().home().join("isolated-test-config"));
        std::fs::create_dir_all(paths.mcp_host_dir())?;
        let peer = temp.path().join("peer.py");
        std::fs::write(&peer, mcp_stdio::STDIO_MCP_SCRIPT)?;
        // Host-inherited servers execute on Host even for SSH owners. No invented SSH
        // transport is necessary to prove actual connection/discovery and scope isolation.
        std::fs::write(
            paths.mcp_host_dir().join("shared.toml"),
            format!(
                "schema_version = 1\nid = 'shared'\nkind = 'server'\nenabled = true\ntransport = 'stdio'\ncommand = 'python3'\nargs = {}\nstartup_timeout_secs = 5\n[env]\nMCP_NO_RESOURCES = '1'\n",
                serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?
            ),
        )?;
        let receipt = factory
            .refresh_mcp_for_owner(&ssh, CancellationToken::new())
            .await?;
        assert!(receipt.catalog_revision > before.revision);
        assert!(
            receipt
                .state
                .servers
                .iter()
                .any(|server| server.id == "shared"
                    && server.lifecycle == ThreadMcpLifecycleKind::Available
                    && server.tool_count == Some(1)),
            "actual state: {:?}",
            receipt.state
        );
        assert!(
            receipt
                .discovery
                .servers
                .iter()
                .any(|server| server.server_id == "shared"
                    && server.status == pl_tool::mcp::McpToolRefreshStatus::Unchanged)
        );
        let selected = fixture.config.mcp_catalog_snapshot(&ssh_scope)?;
        assert!(
            selected
                .entries
                .iter()
                .any(|entry| entry.id == "shared" && entry.inherited_from_host)
        );
        assert!(
            fixture
                .config
                .mcp_catalog_snapshot(&McpScope::Host)?
                .entries
                .iter()
                .any(|entry| entry.id == "shared")
        );
        // No all-scope reload, no Host runtime notification, no activation of another owner.
        assert_eq!(
            fixture.config.mcp_catalog_snapshot(&other_scope)?,
            other_before
        );
        assert_eq!(host.read_snapshot(), host_state);
        assert_eq!(other.read_snapshot(), other_state);

        let reconnected = factory.reconnect_thread_mcp("ssh", Some("shared")).await?;
        assert!(
            reconnected
                .servers
                .iter()
                .any(|server| server.id == "shared"
                    && server.lifecycle == ThreadMcpLifecycleKind::Available)
        );

        // Settings publications (including account/credential edits) are a different source:
        // unlike the scope-only tool refresh above, they must still schedule reconciliation.
        let settings = fixture.config.read()?;
        host.mark_settings_revision(settings.revision);
        let mut updates = host.runtime.subscribe();
        host.start_watcher(factory.clone());
        let committed = fixture.config.update(settings.revision, |desired| {
            let mut next = desired.clone();
            next.instructions.user = "Reconcile after a settings change".into();
            Ok(next)
        })?;
        assert!(committed.revision > settings.revision);
        host.request_settings_reconcile(committed.revision);
        tokio::time::timeout(Duration::from_secs(5), async {
            updates.recv().await?;
            let _command = host.command_lock.lock().await;
            anyhow::ensure!(
                host.read_snapshot()
                    .servers
                    .iter()
                    .any(|server| server.id == "shared"
                        && server.lifecycle == ThreadMcpLifecycleKind::Available)
            );
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        ssh.close(&fixture.events).await?;
        host.close(&fixture.events).await?;
        other.close(&fixture.events).await?;
        Ok(())
    }

    #[tokio::test]
    async fn explicit_ssh_reload_reconciles_open_owner_after_host_reverts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let fixture = close_factory(&store)?;
        let factory = &fixture.factory;
        let paths = crate::config::ConfigPaths::from_config_dir(
            store.paths().home().join("isolated-test-config"),
        );
        let directory = paths.mcp_host_dir();
        let saved_directory = directory.with_extension("saved");
        std::fs::create_dir_all(&directory)?;
        let document = directory.join("shared.toml");
        let peer = temp.path().join("peer.py");
        std::fs::write(&peer, mcp_stdio::STDIO_MCP_SCRIPT)?;
        let original = format!(
            "schema_version = 1\nid = 'shared'\nkind = 'server'\ntransport = 'stdio'\ncommand = 'python3'\nargs = {}\nstartup_timeout_secs = 5\n[env]\nMCP_NO_RESOURCES = '1'\n",
            serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?,
        );
        std::fs::write(&document, &original)?;

        let scope = |alias: &str| McpScope::Ssh {
            ssh_alias: alias.into(),
        };
        let a = scope("a");
        let b = scope("b");
        let resources_a = Arc::new(NativeResources::default());
        let resources_b = Arc::new(NativeResources::default());
        let owner_a = owner(factory, &resources_a, "a", a.clone(), temp.path())?;
        let owner_b = owner(factory, &resources_b, "b", b.clone(), temp.path())?;
        let config = &fixture.config;
        config.reload_thread_mcp_catalog(&a)?;
        factory.reconcile_mcp_owner(&owner_a).await?;
        factory.reconcile_mcp_owner(&owner_b).await?;
        owner_b.start_watcher(factory.clone());
        let baseline = config.mcp_catalog_snapshot(&b)?;
        let mut catalog_updates = config.watch_mcp_catalog(&b)?;

        for host_unreadable in [false, true] {
            let previous = owner_b.runtime.acquire_turn_lease().await?.authorization();
            assert!(previous.is_active());
            if host_unreadable {
                std::fs::rename(&directory, &saved_directory)?;
                std::fs::write(&directory, "not a directory")?;
            } else {
                std::fs::write(&document, format!("{original}EXTERNAL_REVISION = 'H1'\n"))?;
            }
            // Thread-only reload coordinates A, but revokes B's old authority immediately.
            config.reload_thread_mcp_catalog(&a)?;
            factory.reconcile_mcp_owner(&owner_a).await?;
            assert!(!previous.is_active());
            assert_eq!(config.mcp_catalog_snapshot(&b)?, baseline);
            if host_unreadable {
                assert!(
                    !config
                        .mcp_catalog_snapshot(&McpScope::Host)?
                        .diagnostics
                        .is_empty()
                );
                std::fs::remove_file(&directory)?;
                std::fs::rename(&saved_directory, &directory)?;
            } else {
                std::fs::write(&document, &original)?;
            }
            catalog_updates.borrow_and_update();
            let (catalog, affected) = config.reload_mcp_catalog(&b)?;
            assert_eq!(catalog, baseline);
            assert_eq!(affected.as_slice(), std::slice::from_ref(&b));
            factory.reconcile_open_threads_for_scopes(&affected).await;
            // Inspect the real actor directly. This lease request cannot schedule reconciliation.
            tokio::time::timeout(Duration::from_secs(10), async {
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                loop {
                    if let Ok(lease) = owner_b.runtime.acquire_turn_lease().await
                        && lease.authorization().is_active()
                        && lease.authorization() != previous
                        && lease.server_ids().iter().any(|id| id == "shared")
                    {
                        break;
                    }
                    tick.tick().await;
                }
            })
            .await?;
            assert!(!catalog_updates.has_changed()?);

            // Restore the Host scan before the next scenario so H0→failure revokes again.
            config.reload_thread_mcp_catalog(&a)?;
        }
        owner_a.close(&fixture.events).await?;
        owner_b.close(&fixture.events).await?;
        Ok(())
    }

    mod barrier_tests {
        //! Configuration-commit/discovery interleaving with an actual stdio peer and Thread.
        use super::{binding_host, mcp_stdio, owner};
        use crate::session::NativeResources;
        use crate::studio::StudioStore;
        use crate::test_support::storage::close_factory;
        use crate::{
            CreateMcpDocumentRequest, DeleteMcpDocumentRequest, McpScope, UpdateMcpDocumentRequest,
        };
        use any_agent::{
            model::DynModelSession,
            thread::{AgentHost, ThreadError},
            tool::opaque::ToolError,
        };
        use pl_agent_tool::Tool;
        use pl_tool::{
            binding::{ToolCallPolicy, prepare_registration},
            mcp::thread::ThreadMcpTool,
            media::{RetainedToolMedia, ToolMedia, ToolMediaHost},
        };
        use std::{sync::Arc, time::Duration};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_util::sync::CancellationToken;

        #[derive(Debug)]
        struct NoMedia;
        impl ToolMediaHost for NoMedia {
            async fn retain(&self, _: ToolMedia) -> Result<RetainedToolMedia, ToolError> {
                Err(ToolError::new(std::io::Error::other(
                    "the barrier peer returns text only",
                )))
            }
        }

        #[tokio::test]
        async fn committed_delete_must_not_be_regranted_by_late_refresh() -> anyhow::Result<()> {
            revoked_refresh(false, false).await
        }

        #[tokio::test]
        async fn committed_disable_must_not_be_regranted_by_late_refresh() -> anyhow::Result<()> {
            revoked_refresh(true, false).await
        }

        #[tokio::test]
        async fn committed_delete_must_not_be_regranted_by_late_reconnect() -> anyhow::Result<()> {
            revoked_refresh(false, true).await
        }

        #[tokio::test]
        async fn committed_disable_must_not_be_regranted_by_late_reconnect() -> anyhow::Result<()> {
            revoked_refresh(true, true).await
        }

        async fn revoked_refresh(disable: bool, reconnect: bool) -> anyhow::Result<()> {
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = fixture.factory.clone();
            let resources = Arc::new(NativeResources::default());
            let owner = owner(&factory, &resources, "barrier", McpScope::Host, temp.path())?;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let flag = temp.path().join("block-list");
            let log = temp.path().join("requests.jsonl");
            let peer = temp.path().join("peer.py");
            // Extend the shared peer only with a transport barrier, not with refresh semantics.
            let script = mcp_stdio::STDIO_MCP_SCRIPT
        .replace("import json, os, signal, sys, time", "import json, os, signal, socket, sys, time")
        .replace(
            "    elif method == \"tools/list\":",
            "    elif method == \"tools/list\":\n\
             \x20       late_discovery = os.path.exists(os.environ['MCP_LIST_FLAG'])\n\
             \x20       if late_discovery:\n\
             \x20           with socket.create_connection(('127.0.0.1', int(os.environ['MCP_LIST_PORT']))) as barrier:\n\
             \x20               barrier.sendall(b'1')\n\
             \x20               barrier.recv(1)",
        )
        .replace(
            "        schema = {\"type\": \"object\", \"properties\": {}}",
            "        schema = {\"type\": \"object\", \"properties\": {}}\n\
             \x20       schema['description'] = 'late candidate' if late_discovery else 'initial'",
        );
            std::fs::write(&peer, script)?;
            let raw = format!(
                "schema_version = 1\nid = 'barrier'\nkind = 'server'\nenabled = true\n\
         transport = 'stdio'\ncommand = 'python3'\nargs = {}\n\
         startup_timeout_secs = 10\n[env]\nMCP_NO_RESOURCES = '1'\n\
         MCP_LIST_PORT = '{}'\nMCP_LIST_FLAG = {}\nMCP_REQUEST_LOG = {}\n",
                serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?,
                listener.local_addr()?.port(),
                serde_json::to_string(&flag.display().to_string())?,
                serde_json::to_string(&log.display().to_string())?,
            );
            let mut running_refresh = None;
            let mut thread: Option<AgentHost> = None;
            let result = tokio::time::timeout(Duration::from_secs(30), async {
                let (created, _) =
                    fixture
                        .config
                        .create_mcp_document(&CreateMcpDocumentRequest {
                            scope: McpScope::Host,
                            id: "barrier".into(),
                            raw_toml: raw.clone(),
                        })?;
                {
                    let _command = owner.command_lock.lock().await;
                    factory.reconcile_mcp_owner(&owner).await?;
                }
                // Keep a legitimately captured original lease for the delayed-installation proof.
                let initial = owner.runtime.acquire_turn_lease().await?;
                anyhow::ensure!(
                    initial.tools().len() == 1,
                    "actual initial state: {:?}",
                    owner.read_snapshot()
                );
                let original_authorization = initial.authorization();
                anyhow::ensure!(original_authorization.is_active());
                owner.start_watcher(factory.clone());
                std::fs::write(&flag, "block explicit tools/list")?;
                running_refresh = Some({
                    let factory = factory.clone();
                    let owner = owner.clone();
                    tokio::spawn(async move {
                        if reconnect {
                            factory
                                .reconnect_mcp_for_owner(
                                    &owner,
                                    Some("barrier"),
                                    CancellationToken::new(),
                                )
                                .await
                                .map(|(revision, _, _)| revision)
                        } else {
                            factory
                                .refresh_mcp_for_owner(&owner, CancellationToken::new())
                                .await
                                .map(|receipt| receipt.catalog_revision)
                        }
                    })
                });
                let (mut barrier, _) = listener.accept().await?;
                let mut entered = [0];
                barrier.read_exact(&mut entered).await?;
                anyhow::ensure!(entered == [b'1']);
                let before_discovery = owner.runtime.health_snapshot().await?.generation;

                // Queue directory preparation before the configuration watcher, as in the original
                // counterexample. A revoked runtime must reject this acquisition, not return empty success.
                let preparation = async {
                    let command = owner.command_lock.lock().await;
                    let lease = owner.runtime.acquire_turn_lease().await;
                    (command, lease)
                };
                tokio::pin!(preparation);
                anyhow::ensure!(
                    futures::poll!(&mut preparation).is_pending(),
                    "directory preparation did not queue behind the refresh"
                );
                let document = created.document.clone().unwrap();
                let (committed, scopes) = if disable {
                    fixture
                        .config
                        .update_mcp_document(&UpdateMcpDocumentRequest {
                            document: document.clone(),
                            expected_revision: created.revision,
                            raw_toml: raw.replace("enabled = true", "enabled = false"),
                        })?
                } else {
                    fixture
                        .config
                        .delete_mcp_document(&DeleteMcpDocumentRequest {
                            document: document.clone(),
                            expected_revision: created.revision,
                        })?
                };
                // Revocation is synchronous with the actual configuration commit, before notification.
                anyhow::ensure!(
                    !original_authorization.is_active(),
                    "commit did not revoke the captured lease"
                );
                factory.reconcile_open_threads_for_scopes(&scopes).await;
                std::fs::remove_file(&flag)?;
                barrier.write_all(b"1").await?;
                drop(barrier);
                let refresh_result = running_refresh.as_mut().unwrap().await?;
                running_refresh.take();
                let (command, late_acquisition) = preparation.await;
                anyhow::ensure!(
                    owner.runtime.health_snapshot().await?.generation == before_discovery,
                    "revoked discovery published a new runtime generation"
                );
                anyhow::ensure!(
                    late_acquisition.is_err(),
                    "a revoked current generation was exposed as a fresh lease"
                );
                drop(command);
                let superseded = match refresh_result {
                    Ok(revision) => anyhow::bail!(
                        "stale MCP command succeeded with catalogRevision={}, current={}",
                        revision,
                        committed.snapshot.revision
                    ),
                    Err(error) => error,
                };
                anyhow::ensure!(
                    superseded.to_string().contains("superseded"),
                    "unexpected refresh refusal: {superseded}"
                );

                // Observe corrective publication through runtime events; no sleep or timer-based polling.
                let mut updates = owner.runtime.subscribe();
                loop {
                    if let Ok(lease) = owner.runtime.acquire_turn_lease().await
                        && lease.authorization().is_active()
                        && lease.tools().is_empty()
                    {
                        break;
                    }
                    updates.recv().await?;
                }
                let current = factory
                    .refresh_mcp_for_owner(&owner, CancellationToken::new())
                    .await?;
                anyhow::ensure!(
                    current.catalog_revision == committed.snapshot.revision,
                    "stable refresh did not report the new configuration revision"
                );
                anyhow::ensure!(
                    current
                        .state
                        .servers
                        .iter()
                        .all(|server| server.id != "barrier")
                        && current
                            .discovery
                            .servers
                            .iter()
                            .all(|server| server.server_id != "barrier")
                );

                // Even after current empty publication, the original retained lease cannot be installed.
                // Use the real Thread registration boundary, not a direct equality comparison alone.
                let descriptor = initial.tools().first().unwrap().clone();
                let tool =
                    ThreadMcpTool::new(initial, &descriptor.exposed_name, Arc::new(NoMedia))?;
                let prepared = prepare_registration(
                    &descriptor.exposed_name,
                    tool.definition(),
                    ToolCallPolicy::DirectOnly,
                )?;
                let source = pl_provider_fixture::lua_program_source(
                    &descriptor.exposed_name,
                    &serde_json::json!({}),
                );
                thread = Some(AgentHost::start(
                    owner.thread_id.clone(),
                    DynModelSession::new(binding_host::Calls {
                        calls: [("run_code".into(), source)].into(),
                        requests: Default::default(),
                    }),
                )?);
                let current_thread = thread.as_ref().unwrap();
                let registration = current_thread
                    .register_tools(binding_host::native_tools(
                        pl_tool::lua::LuaTool::new(),
                        [tool.registration(prepared)],
                    ))
                    .await;
                if registration.is_ok() {
                    // Try the call through Lua so the peer log exposes any regranted binding.
                    let _outcome = current_thread
                        .run_turn(binding_host::turn("late-call"))
                        .await;
                }
                anyhow::ensure!(
                    matches!(registration, Err(ThreadError::ToolPermissionRevoked)),
                    "late registration was not rejected for revoked authority: {registration:?}"
                );

                // Re-enabling/deleting-and-recreating issues a valid new authority and remains usable.
                let (restored, scopes) = if disable {
                    fixture
                        .config
                        .update_mcp_document(&UpdateMcpDocumentRequest {
                            document,
                            expected_revision: committed.revision,
                            raw_toml: raw.clone(),
                        })?
                } else {
                    fixture
                        .config
                        .create_mcp_document(&CreateMcpDocumentRequest {
                            scope: McpScope::Host,
                            id: "barrier".into(),
                            raw_toml: raw.clone(),
                        })?
                };
                factory.reconcile_open_threads_for_scopes(&scopes).await;
                let restored_receipt = factory
                    .refresh_mcp_for_owner(&owner, CancellationToken::new())
                    .await?;
                anyhow::ensure!(restored_receipt.catalog_revision == restored.snapshot.revision);
                let recovered = owner.runtime.acquire_turn_lease().await?;
                anyhow::ensure!(
                    recovered.authorization().is_active() && recovered.tools().len() == 1
                );
                anyhow::ensure!(
                    !original_authorization.is_active(),
                    "restoration revived the old authority"
                );
                Ok::<_, anyhow::Error>(())
            })
            .await
            .map_err(anyhow::Error::from)
            .and_then(std::convert::identity);

            // Always join the refresh and close the Thread/runtime, including early refusal, timeout,
            // assertion failure and transport errors. Dropping the body also drops its barrier socket.
            owner.cancel_producers();
            let refresh_cleanup = if let Some(refresh) = running_refresh.take() {
                refresh.await.map(|_| ()).map_err(anyhow::Error::from)
            } else {
                Ok(())
            };
            let thread_cleanup = if let Some(thread) = thread {
                thread.close().await.map_err(anyhow::Error::from)
            } else {
                Ok(())
            };
            let owner_cleanup = owner
                .close(&fixture.events)
                .await
                .map_err(anyhow::Error::from);
            let calls = match std::fs::read_to_string(log) {
                Ok(log) => log
                    .lines()
                    .map(serde_json::from_str::<serde_json::Value>)
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .filter(|request| request["method"] == "tools/call")
                    .count(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
                Err(error) => return Err(error.into()),
            };
            anyhow::ensure!(
                calls == 0,
                "revoked configuration accepted {calls} new external calls"
            );
            if let Err(error) = result {
                return Err(error.context(format!("cleanup: refresh={refresh_cleanup:?}, thread={thread_cleanup:?}, owner={owner_cleanup:?}")));
            }
            refresh_cleanup?;
            thread_cleanup?;
            owner_cleanup?;
            Ok(())
        }
    }

    use crate::test_fixture_binding_host as binding_host;

    use crate::test_fixture_mcp_stdio as mcp_stdio;

    mod reconnect_tests {
        //! Physical-owner, cancellation and sibling-isolation proofs for the Studio command.
        use super::{binding_host, mcp_stdio, owner};
        use crate::session::NativeResources;
        use crate::studio::StudioStore;
        use crate::test_support::storage::close_factory;
        use crate::{CreateMcpDocumentRequest, McpScope};
        use any_agent::{
            context::ContextContent,
            model::DynModelSession,
            thread::{AgentHost, ToolOutcome},
            tool::opaque::Registration,
        };
        use anyhow::Context;
        use std::{sync::Arc, time::Duration};
        use tokio_util::sync::CancellationToken;

        fn gated_initialize(port: u16) -> String {
            mcp_stdio::STDIO_MCP_SCRIPT
        .replace(
            "import json, os, signal, sys, time",
            "import json, os, signal, socket, sys, time",
        )
        .replace(
            "    elif method == \"initialize\":",
            &format!("    elif method == \"initialize\":\n        with socket.create_connection(('127.0.0.1', {port})) as gate:\n            gate.sendall(b'1')\n            gate.recv(1)"),
        )
        }

        async fn call_registration(
            id: &str,
            tool_id: &str,
            registration: Registration,
            raw: &str,
        ) -> anyhow::Result<String> {
            let source =
                pl_provider_fixture::lua_program_source(tool_id, &serde_json::from_str(raw)?);
            let thread = AgentHost::start(
                id.into(),
                DynModelSession::new(binding_host::Calls {
                    calls: [("run_code".into(), source)].into(),
                    requests: Default::default(),
                }),
            )?;
            let result = async {
                thread
                    .register_tools(binding_host::native_tools(
                        pl_tool::lua::LuaTool::new(),
                        [registration],
                    ))
                    .await?;
                thread
                    .run_turn(binding_host::turn("reconnect-proof"))
                    .await?;
                let effects = thread.effects().await?;
                let mut deliveries = effects
                    .iter()
                    .flat_map(|effect| effect.deliveries.iter())
                    .filter(|delivery| delivery.tool_id == tool_id);
                let delivery = deliveries
                    .next()
                    .context("original business tool delivery")?;
                anyhow::ensure!(deliveries.next().is_none(), "business call was repeated");
                match &delivery.outcome {
                    // Text-only MCP responses have no Lua data value.
                    ToolOutcome::Succeeded => Ok(delivery
                        .output
                        .content()
                        .iter()
                        .filter_map(|part| match part {
                            ContextContent::Text { text } => Some(text.as_ref()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n")),
                    ToolOutcome::Failed(error) => Ok(error.to_string()),
                    outcome => anyhow::bail!("unexpected business call outcome: {outcome:?}"),
                }
            }
            .await;
            thread.close().await?;
            result
        }

        #[tokio::test]
        async fn reconnect_binding_rejects_wrong_thread_replaced_and_expired_physical_owner()
        -> anyhow::Result<()> {
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = &fixture.factory;
            let resources = Arc::new(NativeResources::default());
            let old = owner(factory, &resources, "same-id", McpScope::Host, temp.path())?;
            let registration =
                super::super::super::mcp_reconnect_tool::registration(factory.clone(), &old)?;
            let output = call_registration(
                "wrong-id",
                "reconnect_mcp",
                registration,
                r#"{"serverId":"fixture"}"#,
            )
            .await?;
            anyhow::ensure!(output.contains("different Thread"), "{output}");
            let frozen =
                super::super::super::mcp_reconnect_tool::registration(factory.clone(), &old)?;
            let current = owner(factory, &resources, "same-id", McpScope::Host, temp.path())?;
            let output = call_registration(
                "same-id",
                "reconnect_mcp",
                frozen,
                r#"{"serverId":"fixture"}"#,
            )
            .await?;
            anyhow::ensure!(output.contains("no longer active"), "{output}");
            anyhow::ensure!(current.runtime.snapshots().await.is_empty());
            let expired =
                super::super::super::mcp_reconnect_tool::registration(factory.clone(), &old)?;
            old.close(&fixture.events).await?;
            drop(old);
            let output = call_registration(
                "same-id",
                "reconnect_mcp",
                expired,
                r#"{"serverId":"fixture"}"#,
            )
            .await?;
            anyhow::ensure!(output.contains("no longer active"), "{output}");
            current.close(&fixture.events).await?;
            Ok(())
        }

        #[tokio::test]
        async fn reconnect_cancellation_and_close_release_the_original_owner_command_boundary()
        -> anyhow::Result<()> {
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = &fixture.factory;
            let resources = Arc::new(NativeResources::default());
            let current = owner(factory, &resources, "cancel", McpScope::Host, temp.path())?;
            let result = async {
    let command = current.command_lock.lock().await;
    let cancellation = CancellationToken::new();
    let reconnect =
        factory.reconnect_mcp_for_owner(&current, Some("fixture"), cancellation.clone());
    tokio::pin!(reconnect);
    assert!(futures::poll!(&mut reconnect).is_pending());
    cancellation.cancel();
    let error = tokio::time::timeout(Duration::from_secs(2), &mut reconnect)
        .await?
        .unwrap_err();
    anyhow::ensure!(error.to_string().contains("cancelled"));
    drop(command);
    anyhow::ensure!(current.command_lock.try_lock().is_ok());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let peer = temp.path().join("slow.py");
    // Signal actual initialize admission, then block; no sleeps infer runtime acceptance.
    std::fs::write(&peer, gated_initialize(listener.local_addr()?.port()))?;
    fixture.config.create_mcp_document(&CreateMcpDocumentRequest {
        scope: McpScope::Host,
        id: "slow".into(),
        raw_toml: format!("schema_version = 1\nid = 'slow'\nkind = 'server'\nenabled = true\ntransport = 'stdio'\ncommand = 'python3'\nargs = {}\nstartup_timeout_secs = 30\n",
            serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?),
    })?;
    let reconnect =
        factory.reconnect_mcp_for_owner(&current, Some("slow"), CancellationToken::new());
    tokio::pin!(reconnect);
    let accepted = tokio::select! {
        result = &mut reconnect => anyhow::bail!("reconnect ended before initialize: {result:?}"),
        accepted = tokio::time::timeout(Duration::from_secs(5), listener.accept()) =>
            accepted.context("close proof: initialize gate never entered")??,
    };
    let closing = current.close(&fixture.events);
    tokio::pin!(closing);
    assert!(futures::poll!(&mut closing).is_pending());
    let error = tokio::time::timeout(Duration::from_secs(2), &mut reconnect)
        .await.context("close proof: reconnect did not observe owner close")?
        .unwrap_err();
    anyhow::ensure!(error.to_string().contains("closing"));
    tokio::time::timeout(Duration::from_secs(5), closing).await.context("close proof: owner did not join reset")??;
    drop(accepted);
    anyhow::ensure!(current.command_lock.try_lock().is_ok());
    anyhow::ensure!(
        factory
            .reconnect_mcp_for_owner(&current, Some("slow"), CancellationToken::new())
            .await
            .is_err()
    );
    Ok::<_, anyhow::Error>(())
    }.await;
            let closed = current.close(&fixture.events).await;
            result?;
            closed?;
            Ok(())
        }

        #[tokio::test]
        async fn failed_reconnect_preserves_current_lease_during_same_configuration_preparation()
        -> anyhow::Result<()> {
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = &fixture.factory;
            let peer = temp.path().join("peer.py");
            std::fs::write(&peer, mcp_stdio::STDIO_MCP_SCRIPT)?;
            for id in ["fixture", "unrelated"] {
                fixture
                    .config
                    .create_mcp_document(&CreateMcpDocumentRequest {
                        scope: McpScope::Host,
                        id: id.into(),
                        raw_toml: format!(
                            "schema_version = 1\nid = '{id}'\nkind = 'server'\nenabled = true\n\
                 transport = 'stdio'\ncommand = 'python3'\nargs = {}\n\
                 startup_timeout_secs = 5\n[env]\nSPECIAL_ENV = '{id}'\nMCP_NO_RESOURCES = '1'\n",
                            serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?,
                        ),
                    })?;
            }
            let resources = Arc::new(NativeResources::default());
            let current = owner(
                factory,
                &resources,
                "failed-reset",
                McpScope::Host,
                temp.path(),
            )?;
            let result = async {
                factory
                    .refresh_mcp_for_owner(&current, CancellationToken::new())
                    .await?;
                let before = current.runtime.acquire_turn_lease().await?;
                let sibling_tools: Vec<_> = before
                    .tools()
                    .iter()
                    .filter(|tool| tool.server_id == "unrelated")
                    .cloned()
                    .collect();
                anyhow::ensure!(!sibling_tools.is_empty());
                // Only a new process sees this failure; the sibling's established session stays live.
                std::fs::write(&peer, "import sys\nsys.exit(1)\n")?;
                let error = factory
                    .reconnect_mcp_for_owner(&current, Some("fixture"), CancellationToken::new())
                    .await
                    .expect_err("replacement handshake must fail");
                anyhow::ensure!(error.to_string().contains("remains unavailable"));
                let resolved = factory.resolve_mcp_owner_snapshot(&current)?;
                // This is the preparation performed for the next actual model step. Unchanged
                // configuration must reuse the current lease without starting optional peers again.
                let next = current
                    .prepare_required(
                        resolved.servers,
                        Some(resolved.authorization),
                        None,
                        &fixture.events,
                        &CancellationToken::new(),
                    )
                    .await?;
                anyhow::ensure!(
                    next.generation() == before.generation(),
                    "same-configuration preparation started a new generation after failed reconnect"
                );
                anyhow::ensure!(
                    next.tools() == sibling_tools,
                    "failed target was re-exposed or an unrelated session was removed"
                );
                let snapshot = current.read_snapshot();
                anyhow::ensure!(
                    snapshot.servers.iter().any(|server| server.id == "fixture"
                        && server.lifecycle == crate::ThreadMcpLifecycleKind::Unavailable),
                    "next model preparation changed the failed target state: {snapshot:?}"
                );
                anyhow::ensure!(
                    snapshot
                        .servers
                        .iter()
                        .any(|server| server.id == "unrelated"
                            && server.lifecycle == crate::ThreadMcpLifecycleKind::Available)
                );
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let closed = current.close(&fixture.events).await;
            result?;
            closed?;
            Ok(())
        }

        #[tokio::test]
        async fn cancelled_accepted_reconnect_recovers_projection_and_preserves_sibling_sessions()
        -> anyhow::Result<()> {
            use pl_agent_tool::Tool;
            use pl_tool::{
                binding::{ToolCallPolicy, prepare_registration},
                mcp::thread::ThreadMcpTool,
                media::{RetainedToolMedia, ToolMedia, ToolMediaHost},
            };
            #[derive(Debug)]
            struct NoMedia;
            impl ToolMediaHost for NoMedia {
                async fn retain(
                    &self,
                    _: ToolMedia,
                ) -> Result<RetainedToolMedia, any_agent::tool::opaque::ToolError> {
                    unreachable!("the peer only returns text")
                }
            }
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = &fixture.factory;
            let peer = temp.path().join("peer.py");
            let log = temp.path().join("requests.jsonl");
            std::fs::write(&peer, mcp_stdio::STDIO_MCP_SCRIPT)?;
            for id in ["fixture", "unrelated"] {
                fixture.config.create_mcp_document(&CreateMcpDocumentRequest {
            scope: McpScope::Host, id: id.into(),
            raw_toml: format!("schema_version = 1\nid = '{id}'\nkind = 'server'\nenabled = true\ntransport = 'stdio'\ncommand = 'python3'\nargs = {}\nstartup_timeout_secs = 5\n[env]\nSPECIAL_ENV = '{id}'\nMCP_SCHEMA_TAG = '{id}'\nMCP_NO_RESOURCES = '1'\nMCP_REQUEST_LOG = {}\n",
                serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?,
                serde_json::to_string(&log.display().to_string())?),
        })?;
            }
            let a_resources = Arc::new(NativeResources::default());
            let b_resources = Arc::new(NativeResources::default());
            let a = owner(factory, &a_resources, "a", McpScope::Host, temp.path())?;
            let b = owner(factory, &b_resources, "b", McpScope::Host, temp.path())?;
            let result =
        async {
            factory
                .refresh_mcp_for_owner(&a, CancellationToken::new())
                .await?;
            factory
                .refresh_mcp_for_owner(&b, CancellationToken::new())
                .await?;
            let b_before = b.runtime.acquire_turn_lease().await?.generation();
            let b_state = b.read_snapshot();
            let a_before = a.runtime.acquire_turn_lease().await?.generation();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            std::fs::write(&peer, gated_initialize(listener.local_addr()?.port()))?;
            a.start_watcher(factory.clone());
            let mut projection = fixture.events.subscribe_topic_signal(
                &crate::StudioProductTopic::ThreadMcp { thread_id: "a".into() })?;
            let cancellation = CancellationToken::new();
            let reconnect = factory.reconnect_mcp_for_owner(&a, Some("fixture"), cancellation.clone());
            tokio::pin!(reconnect);
            let (mut gate, _) = tokio::select! {
                result = &mut reconnect => anyhow::bail!("reset ended before initialize: {result:?}"),
                accepted = tokio::time::timeout(Duration::from_secs(5), listener.accept()) =>
                    accepted.context("cancel proof: initialize gate never entered")??,
            };
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut entered = [0];
            gate.read_exact(&mut entered).await?;
            anyhow::ensure!(entered == *b"1", "initialize gate was not entered");
            cancellation.cancel();
            let error = tokio::time::timeout(Duration::from_secs(2), &mut reconnect).await
                .context("cancel proof: caller cancellation did not return")?.unwrap_err();
            anyhow::ensure!(error.to_string().contains("cancelled"), "{error}");
            // Only the existing watcher may finish the reset and restore projection. No
            // explicit refresh, manual resume_projection or replacement reconnect is allowed.
            gate.write_all(b"1").await?;
            drop(gate);
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let snapshot = a.read_snapshot();
                    if a.projection_ready.load(std::sync::atomic::Ordering::Acquire)
                        && ["fixture", "unrelated"].iter().all(|id| snapshot.servers.iter()
                            .any(|server| server.id == *id
                                && server.lifecycle == crate::ThreadMcpLifecycleKind::Available))
                        && a.runtime.acquire_turn_lease().await?.generation() > a_before
                    {
                        break;
                    }
                    projection.changed().await?;
                }
                Ok::<_, anyhow::Error>(())
            }).await.with_context(|| format!("cancel proof: original watcher did not restore projection; ready={}, state={:?}, requests={}",
                a.projection_ready.load(std::sync::atomic::Ordering::Acquire), a.read_snapshot(),
                std::fs::read_to_string(&log).unwrap_or_default()))??;
            anyhow::ensure!(a.command_lock.try_lock().is_ok(), "background reconcile retained command lock");
            anyhow::ensure!(b.runtime.acquire_turn_lease().await?.generation() == b_before);
            anyhow::ensure!(b.read_snapshot() == b_state);
            for calling in [&a, &b] {
            let lease = calling.runtime.acquire_turn_lease().await?;
            let descriptor = lease
                .tools()
                .iter()
                .find(|tool| tool.server_id == "fixture")
                .ok_or_else(|| anyhow::anyhow!("sibling lost fixture tool"))?
                .clone();
            let tool = ThreadMcpTool::new(lease, &descriptor.exposed_name, Arc::new(NoMedia))?;
            let prepared = prepare_registration(
                &descriptor.exposed_name,
                tool.definition(),
                ToolCallPolicy::DirectOnly,
            )?;
            let output = call_registration(
                &calling.thread_id,
                &descriptor.exposed_name,
                tool.registration(prepared),
                "{}",
            )
            .await?;
            anyhow::ensure!(output.contains("fixture"), "{output}");
            if Arc::ptr_eq(calling, &a) {
                a.close(&fixture.events).await?;
            }
            }
            let requests = std::fs::read_to_string(&log)?
                .lines()
                .map(serde_json::from_str::<serde_json::Value>)
                .collect::<Result<Vec<_>, _>>()?;
            anyhow::ensure!(
                requests
                    .iter()
                    .filter(
                        |request| request["method"] == "initialize" && request["tag"] == "fixture"
                    )
                    .count()
                    == 3
            );
            anyhow::ensure!(
                requests
                    .iter()
                    .filter(|request| request["method"] == "initialize"
                        && request["tag"] == "unrelated")
                    .count()
                    == 2,
                "targeted reconnect restarted an unrelated server"
            );
            anyhow::ensure!(requests.iter().filter(|request| request["method"] == "tools/call").count() == 2,
                "cancellation replayed a business call");
            Ok::<_, anyhow::Error>(())
        }
        .await;
            let a_close = a.close(&fixture.events).await;
            let b_close = b.close(&fixture.events).await;
            result?;
            a_close?;
            b_close?;
            Ok(())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::studio::{StudioStore, storage::write_behind::ThreadWriteBehindWriter};
    use crate::{McpEffectiveSource, McpExecutionLocation};
    use pl_tool::mcp::McpConnector;
    use pl_tool::mcp::config::{
        EffectiveMcpServerConfig, McpExecutionContext, McpServerConfig, McpServerMutationPolicy,
        McpServerSourceKind, McpServerStatusKind, McpServerTransport,
    };

    /// Supplies a failed join handle at the watcher's existing task boundary.
    pub(crate) async fn install_failed_watcher(
        owner: &ThreadMcpOwner,
        message: &'static str,
    ) -> Result<()> {
        let previous = owner.watcher.lock().unwrap().take();
        if let Some(previous) = previous {
            previous.abort();
            if let Err(error) = previous.await
                && !error.is_cancelled()
            {
                return Err(error.into());
            }
        }
        let failed = tokio::spawn(async move { panic!("{message}") });
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !failed.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        *owner.watcher.lock().unwrap() = Some(failed);
        Ok(())
    }

    pub(crate) fn sample_resolved_server(id: &str, url: &str) -> ResolvedThreadMcpServer {
        let config = McpServerConfig {
            enabled: true,
            required: false,
            transport: McpServerTransport::StreamableHttp,
            startup_mode: Default::default(),
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            url: Some(url.to_owned()),
            bearer_token_env_var: None,
            headers: BTreeMap::new(),
            startup_timeout_secs: Some(1),
            tool_timeout_secs: Some(1),
            enabled_tools: None,
            disabled_tools: Vec::new(),
        };
        ResolvedThreadMcpServer {
            id: id.to_owned(),
            effective_source: McpEffectiveSource::HostServer,
            execution_location: McpExecutionLocation::HostRemoteStreamableHttp,
            built_in: false,
            server: EffectiveMcpServerConfig {
                id: id.to_owned(),
                config,
                source_kind: McpServerSourceKind::User,
                source_label: "User".to_owned(),
                source_detail: None,
                status_kind: McpServerStatusKind::Enabled,
                status_message: None,
                mutation_policy: McpServerMutationPolicy::UserEditable,
                bearer_token: None,
                tool_effect: None,
                execution_context: McpExecutionContext::Host,
            },
        }
    }

    // Called from lifecycle's tests so the trigger is the actual early native fence, not
    // request_member_mcp_shutdown or execute_shutdown invoked directly by the fixture.
    pub(crate) async fn exercise_member_mcp_exit_fence(
        runtime: &crate::studio::StudioRuntime,
        factory: &StudioThreadFactory,
        session: &crate::session::SessionRuntime,
        root: &std::path::Path,
        fail_watcher: bool,
    ) -> Result<()> {
        use super::super::tool_bindings::ToolBinding;
        use crate::StudioProductEventKind;
        use crate::session::session_close_tests::member;
        use crate::studio::worktree::worktree_lease::WorkspaceEndpoint;
        use pl_provider_fixture::{FixtureServer, MCP_KEY, MCP_PATH};

        let peer = FixtureServer::start(Vec::new()).await?;
        let mcp = McpRuntime::new(McpConnector::default());
        let mut server = sample_resolved_server(
            "early-close",
            &format!("http://{}{MCP_PATH}", peer.address()),
        );
        server.server.bearer_token = Some(MCP_KEY.to_owned());
        let servers = BTreeMap::from([(server.id.clone(), server)]);
        let lifetime = Arc::new(ThreadToolLifetime::default());
        let id = "early-close-member";
        let owner = ThreadMcpOwner::new(
            OwnerMembership::native(
                id.into(),
                lifetime.clone(),
                factory.mcp_index.observation(id),
            ),
            McpScope::Host,
            root.to_owned(),
            None,
            mcp.handle(),
            servers.clone(),
        );
        factory.mcp_index.register(&owner);
        owner
            .runtime
            .reconcile(
                servers
                    .into_iter()
                    .map(|(id, entry)| (id, entry.server))
                    .collect(),
            )
            .await?;
        owner
            .refresh_snapshot(&factory.services.product_events)
            .await;
        assert_eq!(
            owner.read_snapshot().servers[0].lifecycle,
            ThreadMcpLifecycleKind::Available
        );
        assert_eq!(
            owner.runtime.acquire_turn_lease().await?.server_ids(),
            &["early-close"]
        );

        // 该局部资源 fixture 没有产品目录，但仍显式提供同一工作区的稳定会话所有者。
        let _conversation = factory
            .services
            .store
            .conversation_store_for("early-close-project", &owner.thread_id)
            .await?;
        member(session, &owner.thread_id, None, root).await?;
        let member = session
            .observed_thread(&owner.thread_id)
            .expect("assembled member");
        let scope = session.native_resources(&member)?;
        let incarnation = Arc::new(());
        let usage = factory
            .services
            .worktrees
            .reserve_workspace(&owner.thread_id, WorkspaceEndpoint::Local)?;
        scope.prepare_binding(ToolBinding {
            assignment: None,
            workspace_usage: usage.downgrade(),
            lifetime: lifetime.clone(),
            incarnation: incarnation.clone(),
            authorization: any_agent::tool::opaque::ToolAuthorization::unique(),
            catalog: None,
            policy_key: String::new(),
            policies: BTreeMap::new(),
            project: WorkspaceRecord {
                id: "early-close-project".into(),
                kind: crate::WorkspaceKind::Project,
                name: "early-close-project".into(),
                path: root.to_string_lossy().into_owned(),
                ssh_alias: None,
                updated_at: 0,
            },
            workspace: ToolWorkspace::new(pl_tool::workspace::AgentWorkspace::local(root)),
            execution_facts: Vec::new(),
            workspace_unavailable: false,
            workspace_authorization: any_agent::tool::opaque::ToolAuthorization::unique(),
            remote: None,
            ssh_profile: None,
            lsp_lease: None,
            lsp_binding_id: None,
        })?;
        scope.mcp.attach(&owner);
        factory.bind_resource_scope(&owner.thread_id, &scope)?;
        if fail_watcher {
            install_failed_watcher(&owner, "member MCP watcher regression failure").await?;
        } else {
            owner.start_watcher(factory.clone());
        }

        // Hold the real MCP command boundary, not a parallel close model. Releasing it lets
        // the early MCP task advance only after session close has entered its shared run.
        let command_gate = owner.command_lock.lock().await;
        let mut events = factory.services.product_events.subscribe_topic(
            &crate::StudioProductTopic::ThreadMcp {
                thread_id: owner.thread_id.clone(),
            },
        );
        assert!(runtime.fence_exit_admission().await.is_empty());
        assert!(lifetime.cancellation.is_cancelled());
        let first = owner
            .shutdown
            .lock()
            .unwrap()
            .clone()
            .expect("fence starts owned stop");
        assert!(runtime.fence_exit_admission().await.is_empty());
        assert!(first.ptr_eq(owner.shutdown.lock().unwrap().as_ref().unwrap()));
        let final_close = Box::pin(session.close_session());
        drop(command_gate);

        if fail_watcher {
            // The real JoinError is retained by the original owner; an early broadcast is
            // not allowed to fabricate a successful close or silently remove the binding.
            let report = final_close.await;
            assert_eq!(report.len(), 1, "{report:?}");
            assert_eq!(report[0].0, owner.thread_id);
            assert!(format!("{:?}", report[0].1).contains("member MCP watcher regression failure"));
            let retained = first.peek().expect("final join records the real result");
            assert!(
                retained
                    .as_ref()
                    .unwrap_err()
                    .to_string()
                    .contains("join MCP watcher")
            );
            assert!(owner.runtime.health_snapshot().await.is_ok());
            assert!(
                scope
                    .mcp
                    .current()
                    .is_some_and(|current| Arc::ptr_eq(&current, &owner))
            );
            assert!(scope.binding().is_some());
            assert!(session.observed_thread(&owner.thread_id).is_some());
            assert_eq!(session.phase(), crate::session::SessionPhase::Closing);
            // Explicit retry after the error has been observed uses the retained owner.
            let report = session.close_session().await;
            assert!(report.is_empty(), "{report:?}");
            assert!(!first.ptr_eq(owner.shutdown.lock().unwrap().as_ref().unwrap()));
        } else {
            // No completion future is polled here. Only the dropped early request can
            // advance the actual connector/service shutdown and publish its successful ACK.
            loop {
                if let StudioProductEventKind::ThreadMcpStateChanged(snapshot) =
                    events.recv().await?.kind
                    && snapshot.thread_id == owner.thread_id
                    && snapshot.servers.is_empty()
                {
                    break;
                }
            }
            assert!(owner.runtime.health_snapshot().await.is_err());
            assert!(
                first.clone().await.is_ok(),
                "member MCP shutdown publishes its real completion ACK"
            );
            let closed_generation = owner.read_snapshot().generation;
            assert!(runtime.fence_exit_admission().await.is_empty());
            assert!(first.ptr_eq(owner.shutdown.lock().unwrap().as_ref().unwrap()));
            let report = final_close.await;
            assert!(report.is_empty(), "{report:?}");
            assert!(session.close_session().await.is_empty());
            assert_eq!(owner.read_snapshot().generation, closed_generation);
            assert!(matches!(first.peek(), Some(Ok(()))));
        }
        assert!(scope.mcp.current().is_none());
        assert!(scope.binding().is_none());
        assert!(!scope.has_obligations());
        assert_eq!(session.phase(), crate::session::SessionPhase::Closed);
        assert!(session.observed_thread(&owner.thread_id).is_none());
        assert!(owner.runtime.health_snapshot().await.is_err());
        peer.finish().await?;
        Ok(())
    }

    #[tokio::test]
    async fn thread_mcp_owners_are_isolated_per_thread_and_emit_connecting_and_shutdown_states()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.clone());
        let events = ProductEventBus::new(store, writer);
        events.initialize_directories().await?;

        let connector = McpConnector::default();
        let runtime_a = McpRuntime::new(connector.clone());
        let runtime_b = McpRuntime::new(connector);

        let mut servers_a = BTreeMap::new();
        servers_a.insert(
            "srv_a".to_owned(),
            sample_resolved_server("srv_a", "http://127.0.0.1:9/mcp"),
        );
        let mut servers_b = BTreeMap::new();
        servers_b.insert(
            "srv_b".to_owned(),
            sample_resolved_server("srv_b", "http://127.0.0.1:9/mcp"),
        );

        let owner_a = standalone_mcp_owner(
            "thread-a".to_owned(),
            ProducerLifetime::native(Arc::new(ThreadToolLifetime::default())),
            McpScope::Host,
            temp.path().to_path_buf(),
            None,
            runtime_a.handle(),
            servers_a.clone(),
        );
        let owner_b = standalone_mcp_owner(
            "thread-b".to_owned(),
            ProducerLifetime::native(Arc::new(ThreadToolLifetime::default())),
            McpScope::Host,
            temp.path().to_path_buf(),
            None,
            runtime_b.handle(),
            servers_b.clone(),
        );

        // Initial snapshot starts in `Connecting` state.
        let snap_a0 = owner_a.read_snapshot();
        // An owner that never published sits on the logical observation watermark; the first
        // published frame is the next revision.
        assert_eq!(snap_a0.generation, 0);
        assert_eq!(
            snap_a0.servers[0].lifecycle,
            ThreadMcpLifecycleKind::Connecting
        );

        // Reconcile both runtimes independently.
        owner_a
            .runtime
            .reconcile(
                servers_a
                    .iter()
                    .map(|(k, v)| (k.clone(), v.server.clone()))
                    .collect(),
            )
            .await?;
        owner_a.refresh_snapshot(&events).await;

        owner_b
            .runtime
            .reconcile(
                servers_b
                    .iter()
                    .map(|(k, v)| (k.clone(), v.server.clone()))
                    .collect(),
            )
            .await?;
        owner_b.refresh_snapshot(&events).await;

        let snap_a1 = owner_a.read_snapshot();
        assert_eq!(
            snap_a1.servers[0].lifecycle,
            ThreadMcpLifecycleKind::Unavailable
        );
        let snap_b1 = owner_b.read_snapshot();
        assert_eq!(
            snap_b1.servers[0].lifecycle,
            ThreadMcpLifecycleKind::Unavailable
        );

        // Reconnecting `srv_a` on `thread-a` transitions `srv_a` to `Connecting` without touching `thread-b`.
        owner_a.publish_connecting(Some("srv_a"), &events);
        assert_eq!(
            owner_a.read_snapshot().servers[0].lifecycle,
            ThreadMcpLifecycleKind::Connecting
        );
        assert_eq!(owner_b.read_snapshot().generation, snap_b1.generation);

        // Closing `thread-a` transitions `thread-a` through `ShuttingDown` -> `servers: []` while `thread-b` stays intact.
        owner_a.publish_shutting_down(&events);
        assert_eq!(
            owner_a.read_snapshot().servers[0].lifecycle,
            ThreadMcpLifecycleKind::ShuttingDown
        );
        owner_a.runtime.shutdown().await?;
        owner_a.publish_closed(&events);
        assert!(owner_a.read_snapshot().servers.is_empty());

        // `thread-b` is still alive and independent.
        assert_eq!(owner_b.read_snapshot().servers.len(), 1);
        owner_b.runtime.shutdown().await?;
        Ok(())
    }

    /// A product event bus over an isolated Studio store, as the projection consumers expect.
    async fn product_events_fixture() -> Result<(tempfile::TempDir, ProductEventBus)> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.clone());
        let events = ProductEventBus::new(store, writer);
        events.initialize_directories().await?;
        Ok((temp, events))
    }

    /// One incarnation of `thread_id` sharing `index`'s observation lineage, with no configured
    /// server: a live member that owns zero servers.
    fn index_owner(
        index: &crate::studio::thread_factory::mcp_index::ThreadMcpIndex,
        thread_id: &str,
    ) -> Arc<ThreadMcpOwner> {
        ThreadMcpOwner::new(
            OwnerMembership::instance(thread_id.to_owned(), index.observation(thread_id)),
            McpScope::Host,
            std::env::temp_dir(),
            None,
            McpRuntime::new(McpConnector::default()).handle(),
            BTreeMap::new(),
        )
    }

    /// The published frames of one logical Thread stay ordered across close and reopen, and an
    /// owner with zero servers is reported as active rather than as a missing owner.
    #[tokio::test]
    async fn published_frames_are_monotonic_across_close_and_reopen() -> Result<()> {
        let (_temp, events) = product_events_fixture().await?;
        let index = crate::studio::thread_factory::mcp_index::ThreadMcpIndex::default();

        let first = index_owner(&index, "reopen-frames");
        index.register(&first);
        first.emit_initial(&events);
        let opened = first.read_snapshot();
        assert!(
            opened.active,
            "a live owner without configured servers is active, not a cold Thread"
        );
        assert!(opened.servers.is_empty());
        assert!(
            opened.generation > 0,
            "the first frame is newer than the baseline read before registration"
        );

        first.publish_shutting_down(&events);
        assert!(
            first.read_snapshot().generation > opened.generation,
            "the shutdown frame is newer than the open frame"
        );
        first.publish_closed(&events);
        let closed = first.read_snapshot();
        assert!(!closed.active, "the close frame states no owner is active");
        assert!(closed.servers.is_empty());
        assert!(closed.generation > opened.generation);

        index.remove(&first);
        let (owner, watermark) = index.owner_or_watermark("reopen-frames");
        assert!(owner.is_none());
        assert_eq!(
            watermark, closed.generation,
            "a cold read after close reports exactly the closed watermark"
        );
        drop(first);

        let reopened = index_owner(&index, "reopen-frames");
        index.register(&reopened);
        reopened.emit_initial(&events);
        let reopened_snapshot = reopened.read_snapshot();
        assert!(reopened_snapshot.active);
        assert!(
            reopened_snapshot.generation > closed.generation,
            "a same-id reopen publishes higher than the closed watermark, so a monotonic client \
             clock never drops it"
        );
        Ok(())
    }

    /// The installer subscribes before the first catalog build and starts from `borrow()`; a
    /// catalog announced during that build must still wake its first wait.
    #[tokio::test]
    async fn a_catalog_announced_after_subscribing_wakes_the_first_wait() -> Result<()> {
        let (_temp, events) = product_events_fixture().await?;
        let index = crate::studio::thread_factory::mcp_index::ThreadMcpIndex::default();
        let owner = index_owner(&index, "catalog-window");
        index.register(&owner);

        // `HostMcp::launch` subscribes here, before it builds the initial catalog from the lease.
        let mut changes = owner.catalog_changes();
        assert!(
            !changes.has_changed()?,
            "a fresh subscription has seen the current value"
        );

        owner.emit_initial(&events);
        let observed = *changes.borrow();
        assert!(
            changes.has_changed()?,
            "the installer's `borrow()` must not consume the announced target"
        );
        changes
            .changed()
            .await
            .expect("the announced target is ready without another publish");
        assert_eq!(*changes.borrow_and_update(), observed);
        assert!(!changes.has_changed()?);
        Ok(())
    }
}
