mod activity;
#[cfg(test)]
mod agy_live_acceptance;
mod close;
pub(in crate::studio::runtime) mod continuation;
#[cfg(test)]
mod host_context_tests;
mod interaction_projection;
mod permission_decisions;
mod report_delivery;
mod statistics;
mod throughput;
mod wakeup;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use pl_acp::session::schema as sdk;
use pl_acp::session::{
    AutomaticPermissionPolicy, Driver, Exit, HostContextEvent, Observer, OpenRequest, OpenSetup,
    RunId, Session, SessionTitleUpdate,
};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::studio::WorkspaceUsageLease;
use crate::studio::runtime::acp_accounts::{AccountConnection, AccountConnectionLease};
use crate::studio::runtime::acp_host_mcp::{HostMcp, HostMcpLaunch};
use crate::studio::runtime::state_cell::{AsyncStateCell, StateCell};
use crate::studio::thread_factory::StudioThreadFactory;
use crate::studio::thread_factory::mcp_index::ThreadMcpSlot;
use crate::{
    AcpHostMcpSummary, AcpLatestTurnHostState, AcpSessionReference, studio::records::AcpPeerTitle,
};
use close::{CloseMachine, CloseStatus};
pub(crate) use continuation::{ParkRegistration, ParkRegistrationReceipt};
pub(in crate::studio::runtime) use permission_decisions::PermissionDecision;
use permission_decisions::{PermissionDecisions, TerminalPermission};
use pl_studio_statistics::ledger::calls::AcpCostSessionOrigin;
use report_delivery::ReportSlot;
use statistics::AcpStatistics;

/// A thin delivery into the original parent's inbox, bound by the Session owner.
pub(crate) type AcpReportDelivery = Arc<
    dyn Fn(
            pl_acp::session::Completed,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
        + Send
        + Sync,
>;

static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

/// Exact local reclamation facts, independent of the peer's history or close capability.
#[derive(Debug, Clone)]
pub(crate) struct AcpCloseOutcome {
    pub(crate) exit: Option<Arc<Exit>>,
    status: CloseStatus,
    pub(crate) driver_error: Option<String>,
}

struct Owned {
    driver: Option<Driver>,
    join: Option<JoinHandle<Exit>>,
    exit: Option<Arc<Exit>>,
    account: Option<AccountConnectionLease>,
    usage: Option<WorkspaceUsageLease>,
    driver_error: Option<String>,
    association: Option<Association>,
    remote_claim: Option<pl_studio_session::directory_state::AcpRemoteSessionClaim>,
    activity_join: Option<JoinHandle<()>>,
    title_join: Option<JoinHandle<()>>,
    report_join: Option<JoinHandle<()>>,
    /// AGY 测量 worker：串行读同一远端库，把已受理终态补全为实测。
    measurement_join: Option<JoinHandle<()>>,
    interaction_wakeup_join: Option<JoinHandle<Result<()>>>,
}

#[derive(Clone)]
struct Association {
    events: crate::studio::StudioDirectoryState,
    session: crate::studio::records::SessionDirectoryRecord,
    agent: crate::studio::records::AgentDirectoryRecord,
    baseline: Option<(
        crate::studio::records::SessionDirectoryRecord,
        crate::studio::records::AgentDirectoryRecord,
    )>,
}

#[derive(Clone)]
pub(super) struct AcpAccountSummary {
    pub(super) id: String,
    pub(super) display_name: String,
    pub(super) service_kind: &'static str,
}

impl From<&crate::config::AcpServiceDefinition> for AcpAccountSummary {
    fn from(definition: &crate::config::AcpServiceDefinition) -> Self {
        Self {
            id: definition.id.clone(),
            display_name: definition.display_name.clone(),
            service_kind: if definition.template_kind().is_some() {
                "managed"
            } else {
                "custom"
            },
        }
    }
}

struct MountedHostMcp {
    injected: AtomicBool,
    transport: Option<&'static str>,
    tool_count: u32,
    calls: Arc<AtomicU64>,
    sensitive_values: Vec<String>,
}

impl MountedHostMcp {
    fn sensitive_values(definition: &sdk::McpServer) -> Vec<String> {
        let mut values = Vec::new();
        match definition {
            sdk::McpServer::Http(http) => {
                values.push(http.url.clone());
                for header in &http.headers {
                    values.push(header.value.clone());
                    if let Some((scheme, token)) = header.value.split_once(' ')
                        && scheme.eq_ignore_ascii_case("Bearer")
                    {
                        values.push(token.to_owned());
                    }
                }
            }
            sdk::McpServer::Stdio(stdio) => {
                values.extend(stdio.env.iter().map(|variable| variable.value.clone()));
            }
            _ => {}
        }
        values.retain(|value| !value.is_empty());
        values.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        values.dedup();
        values
    }
}

#[derive(Default)]
struct TurnHostStates {
    recent: VecDeque<AcpLatestTurnHostState>,
    confirmed: Option<String>,
    // Preparation, admission and response all hold the SDK state lock first.
    // A selected candidate becomes pending on local SDK admission, which does
    // not prove publication or receipt by the peer.
    selected: Option<RunId>,
    pending: Option<(RunId, AcpLatestTurnHostState)>,
}

impl TurnHostStates {
    fn observe(&mut self, event: HostContextEvent<'_>) {
        match event {
            HostContextEvent::Preparing { run, context } => {
                if let [sdk::ContentBlock::Text(text)] = context.as_slice()
                    && self.confirmed.as_deref() == Some(text.text.as_str())
                {
                    context.clear();
                }
                self.selected = (!context.is_empty()).then_some(run);
            }
            HostContextEvent::Responded { run, received } => {
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|(pending, _)| *pending == run)
                {
                    let (_, state) = self.pending.take().expect("matched pending host state");
                    if received {
                        self.confirmed = Some(state.content.clone());
                        // SDK publication failure and a peer RPC error can share
                        // the same result path. Only a business response proves
                        // this context reached the peer.
                        self.recent.truncate(1);
                        self.recent.push_front(state);
                    }
                }
            }
            HostContextEvent::Compacted => {
                self.confirmed = None;
                // A later response to the pre-compaction prompt cannot restore it.
                self.pending = None;
            }
        }
    }
}

/// Keep queued SDK commands from starting after a cancellable caller drops its
/// actual operation permit. A command already admitted remains owned by its run.
pub(crate) struct AcpUnsentPrompt(pl_acp::session::UserPromptAdmission);

impl AcpUnsentPrompt {
    pub(super) fn new() -> Self {
        Self(pl_acp::session::UserPromptAdmission::new(Default::default()))
    }

    pub(super) fn token(&self) -> pl_acp::session::UserPromptAdmission {
        self.0.clone()
    }

    pub(super) fn retain(token: pl_acp::session::UserPromptAdmission) -> Self {
        Self(token)
    }
}

impl Drop for AcpUnsentPrompt {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// The actual ACP branch, allocated and registered before launch starts.
/// No protocol updates or transcript are copied into this owner.
pub(crate) struct AcpResources {
    pub(crate) instance: u64,
    /// Non-repeating source identity for durable reports and opaque cursors across host restarts.
    pub(crate) generation: String,
    pub(crate) workspace_id: String,
    pub(super) account_summary: AcpAccountSummary,
    pub(super) protocol_cwd: OnceLock<String>,
    pub(in crate::studio) references:
        OnceLock<Arc<crate::studio::runtime::session_references::Reader>>,
    turn_host_states: Arc<StateCell<TurnHostStates>>,
    ready_lsp_languages: StateCell<std::collections::BTreeSet<String>>,
    pub(crate) completion: super::AcpSessionCompletion,
    /// Whether preparation starts parked, with no initiating display consumer.
    pub(super) opens_headless: bool,
    session: OnceLock<Session>,
    pub(crate) cancellation: CancellationToken,
    permission_decisions: Arc<PermissionDecisions>,
    initial_configuration: AtomicBool,
    sdk_cleanup: pl_acp::auth::CleanupBudget,
    close_machine: StateCell<CloseMachine>,
    close_delete: CancellationToken,
    pub(crate) thread_id: OnceLock<String>,
    /// The opener may still owe the directory association of a successful remote open.
    pub(super) open_publication: Mutex<()>,
    owned: AsyncStateCell<Owned>,
    /// 绑定到本次执行的统计适配器；协议 hook 由此获得唯一统计 sink。
    statistics: OnceLock<Arc<AcpStatistics>>,
    interaction_wakeup_error: watch::Sender<Option<String>>,
    association_gate: Mutex<()>,
    obligations: AtomicBool,
    host_mcp: StateCell<Option<HostMcp>>,
    host_preparation: Mutex<()>,
    /// This member's own MCP owner. Sibling ACP sessions sharing one account process each keep a
    /// separate slot, so their upstream connections never mix.
    mcp: ThreadMcpSlot,
    /// The factory that published the owner's observations; it also owns its close completion.
    mcp_factory: OnceLock<StudioThreadFactory>,
    pub(in crate::studio::runtime) host_tools: super::host_tools::HostTools,
    pub(crate) program_owner: Arc<OnceLock<any_agent::thread::AgentHost>>,
    installer_abort: OnceLock<tokio::task::AbortHandle>,
    pub(in crate::studio::runtime) workspace_tools:
        OnceLock<Arc<super::super::acp_workspace_tools::WorkspaceTools>>,
    pub(in crate::studio::runtime) workflow_plan: OnceLock<Arc<super::AcpWorkflowPlanOwner>>,
    /// Member lease of the account-cached image; the account retains its own lease until
    /// the entire ACP process tree is joined, independently of this session's service.
    mcp_frontend: StateCell<Option<crate::host_mcp_assets::HostMcpAsset>>,
    mounted_mcp: OnceLock<MountedHostMcp>,
    /// Immutable before publication, including if cancellation wins the race with delivery.
    pub(crate) direct_report: Option<Arc<crate::session::host_agent_tools::once::DirectReport>>,
    report_delivery: OnceLock<AcpReportDelivery>,
    report_slot: StateCell<ReportSlot>,
    report_retry: Arc<tokio::sync::Notify>,
    /// Publication may outlive the member operation permit (e.g. a queued replacement).
    prompt_publication: Arc<Mutex<()>>,
    pub(super) composer_receipts:
        std::sync::Mutex<std::collections::VecDeque<(String, crate::AcpComposerReceipt)>>,
    /// The one ephemeral continuation owner for this physical ACP instance.
    /// It is deliberately not persisted and is driven by the interaction
    /// wakeup worker below.
    pub(super) continuation: Arc<continuation::ContinuationOwner>,
    activity_updates: watch::Sender<()>,
    /// Serializes ACP prompt admission with park claims and user
    /// prompt/replacement/Stop invalidation.  It is held only for the SDK
    /// admission call, never while waiting for readiness or delivery.
    pub(super) prompt_admission: Mutex<()>,
    /// Formal host-level automatic permission policy frozen at session open.
    permission_policy: AutomaticPermissionPolicy,
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) retirement_pause: crate::studio::io_pause::IoPause,
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) recover_retire_pause: crate::studio::io_pause::IoPause,
    #[cfg(test)]
    pub(super) composer_prepare_pause: crate::studio::io_pause::IoPause,
    #[cfg(test)]
    pub(super) composer_submit_pause: crate::studio::io_pause::IoPause,
}

impl std::fmt::Debug for AcpResources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpResources")
            .field("instance", &self.instance)
            .finish_non_exhaustive()
    }
}

impl AcpResources {
    pub(super) fn new(
        workspace_id: String,
        account_summary: AcpAccountSummary,
        completion: super::AcpSessionCompletion,
        opens_headless: bool,
        permission_policy: AutomaticPermissionPolicy,
        direct_report: Option<Arc<crate::session::host_agent_tools::once::DirectReport>>,
    ) -> Arc<Self> {
        let sdk_cleanup = pl_acp::auth::CleanupBudget::new(Duration::from_secs(5));
        let cancellation = CancellationToken::new();
        Arc::new(Self {
            instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
            direct_report,
            generation: uuid::Uuid::new_v4().to_string(),
            workspace_id,
            account_summary,
            protocol_cwd: OnceLock::new(),
            references: OnceLock::new(),
            turn_host_states: Arc::new(StateCell::new(TurnHostStates::default())),
            ready_lsp_languages: StateCell::new(std::collections::BTreeSet::new()),
            completion,
            opens_headless,
            session: OnceLock::new(),
            permission_decisions: Arc::new(PermissionDecisions::new(cancellation.clone())),
            cancellation,
            initial_configuration: AtomicBool::new(false),
            sdk_cleanup,
            close_machine: StateCell::new(CloseMachine::default()),
            close_delete: CancellationToken::new(),
            thread_id: OnceLock::new(),
            open_publication: Mutex::new(()),
            owned: AsyncStateCell::new(Owned {
                driver: None,
                join: None,
                exit: None,
                account: None,
                usage: None,
                driver_error: None,
                association: None,
                remote_claim: None,
                activity_join: None,
                title_join: None,
                report_join: None,
                measurement_join: None,
                interaction_wakeup_join: None,
            }),
            statistics: OnceLock::new(),
            interaction_wakeup_error: watch::channel(None).0,
            obligations: AtomicBool::new(true),
            association_gate: Mutex::new(()),
            host_mcp: StateCell::new(None),
            host_preparation: Mutex::new(()),
            mcp: ThreadMcpSlot::default(),
            mcp_factory: OnceLock::new(),
            host_tools: super::host_tools::HostTools::default(),
            program_owner: Arc::new(OnceLock::new()),
            installer_abort: OnceLock::new(),
            workspace_tools: OnceLock::new(),
            workflow_plan: OnceLock::new(),
            mcp_frontend: StateCell::new(None),
            mounted_mcp: OnceLock::new(),
            report_delivery: OnceLock::new(),
            report_slot: StateCell::new(ReportSlot::default()),
            report_retry: Arc::default(),
            prompt_publication: Arc::default(),
            composer_receipts: Default::default(),
            continuation: Default::default(),
            activity_updates: watch::channel(()).0,
            prompt_admission: Mutex::new(()),
            permission_policy,
            #[cfg(all(test, target_os = "linux"))]
            retirement_pause: Default::default(),
            #[cfg(all(test, target_os = "linux"))]
            recover_retire_pause: Default::default(),
            #[cfg(test)]
            composer_prepare_pause: Default::default(),
            #[cfg(test)]
            composer_submit_pause: Default::default(),
        })
    }

    pub(crate) fn try_hold_prompt_publication(
        &self,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, pl_acp::session::Error> {
        self.prompt_publication
            .clone()
            .try_lock_owned()
            .map_err(|_| pl_acp::session::Error::Busy)
    }

    /// Read the existing SDK owner, not the resident lifetime lease. The caller has
    /// sealed member operations and holds prompt publication, including replacements.
    pub(crate) fn ensure_worktree_close_idle(&self) -> Result<()> {
        if self.initial_configuration.load(Ordering::Acquire) {
            anyhow::bail!("ACP child configuration is still settling; wait before closing");
        }
        let (snapshot, ()) = self.session()?.snapshot_with(|_| ());
        anyhow::ensure!(
            snapshot.active_run.is_none()
                && snapshot.stopping_run.is_none()
                && !snapshot.config_pending,
            "wait for or interrupt ACP child execution before closing its worktree"
        );
        if let Some(program) = self.program_owner.get() {
            let state = program.snapshot();
            anyhow::ensure!(
                state.tasks.values().all(|task| task.status.is_terminal())
                    && state.tool_cleanup.pending == 0
                    && state.tool_cleanup.failures.is_empty(),
                "ACP child workspace tools are still settling; wait before closing"
            );
        }
        Ok(())
    }

    pub(crate) fn session(&self) -> Result<&Session> {
        self.session.get().context("ACP process is not initialized")
    }

    /// 把唯一统计服务绑定到这次执行并交付协议统计端口；适配器只能绑定一次，由首次装配持有。
    pub(in crate::studio::runtime::acp_business) fn bind_statistics(
        &self,
        service: &crate::studio::runtime::statistics::StatisticsService,
        identity: &crate::AgentThreadIdentity,
        definition: &crate::config::AcpServiceDefinition,
        session_origin: AcpCostSessionOrigin,
    ) -> Option<Arc<dyn pl_acp::session::AcpStatisticsPort>> {
        let adapter = AcpStatistics::bind(
            service,
            identity,
            definition,
            &self.generation,
            session_origin,
            self.cancellation.clone(),
        );
        self.statistics.set(adapter).ok()?;
        self.statistics.get().map(|adapter| adapter.port())
    }

    pub(in crate::studio::runtime::acp_business::resources) fn statistics(
        &self,
    ) -> Option<&Arc<AcpStatistics>> {
        self.statistics.get()
    }

    /// 远端会话 id 已知：之后的对端费用报告按它归属。
    pub(in crate::studio::runtime::acp_business) fn retain_remote_session(
        &self,
        remote_session_id: &str,
    ) {
        if let Some(statistics) = self.statistics() {
            statistics.retain_remote_session(remote_session_id);
        }
    }

    pub(crate) fn begin_initial_configuration(&self) {
        self.initial_configuration.store(true, Ordering::Release);
    }

    pub(crate) fn finish_initial_configuration(&self) {
        self.initial_configuration.store(false, Ordering::Release);
    }

    /// Concurrent send/configure cannot bypass a new child's first-message setup.
    pub(crate) fn ensure_input_ready(&self) -> Result<(), pl_acp::session::Error> {
        if self.cancellation.is_cancelled() {
            return Err(pl_acp::session::Error::Closed);
        }
        if self.initial_configuration.load(Ordering::Acquire) {
            return Err(pl_acp::session::Error::Busy);
        }
        Ok(())
    }

    /// Registers a park against the currently active, exact origin run.
    ///
    /// The Host MCP adapter performs its Owner ACK/readiness work before
    /// calling this entry point.  The SDK snapshot is still checked here so a
    /// stale or replaced origin cannot acquire a continuation lease.
    pub(in crate::studio::runtime) async fn register_park(
        &self,
        registration: ParkRegistration,
    ) -> Result<ParkRegistrationReceipt> {
        let _admission = self.prompt_admission.lock().await;
        self.ensure_input_ready()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        self.session()?
            .snapshot_with(|snapshot| {
                ensure!(
                    snapshot.ready && !snapshot.closing,
                    "ACP session is not ready for a park"
                );
                let active = snapshot
                    .active_run
                    .filter(|run| *run == registration.origin)
                    .context("ACP park origin is no longer the active prompt")?;
                // Publish intent at the same cut as the qualified SDK run,
                // before its physical completion can be observed.
                self.continuation
                    .register(registration, &self.generation, active.instance)
            })
            .1
    }

    /// Submit collaboration input under the same gate as Composer and host wakeups.
    /// The spawn owner may send its first message while it still owns configuration admission.
    pub(crate) async fn submit_collaboration_prompt(
        &self,
        content: Vec<sdk::ContentBlock>,
        initial: bool,
        cancellation: &CancellationToken,
    ) -> Result<RunId, pl_acp::session::Error> {
        use pl_acp::session::Error;
        let _gate = self.hold_business_prompt_admission().await?;
        if initial {
            if self.cancellation.is_cancelled() {
                return Err(Error::Closed);
            }
        } else {
            self.ensure_input_ready()?;
        }
        let session = self.session().map_err(|_| Error::NotReady)?;
        self.ensure_report_slot(session, initial)?;
        let continuation = self.continuation.clone();
        let admitted = move |_| continuation.revoke();
        // The driver checks cancellation under the admission lock at commit, not
        // just before queueing. Dropping an unsent guard must not cancel its caller.
        // Always join the reply: cancellation cannot retract an admitted RunId.
        let admission = AcpUnsentPrompt::retain(pl_acp::session::UserPromptAdmission::new(
            cancellation.child_token(),
        ));
        if !initial
            && !self.has_parent_report_delivery()
            && let Some(run) = session.snapshot().await?.active_run
        {
            session
                .replace_with_admission(
                    run,
                    content,
                    Vec::new(),
                    pl_acp::session::ReplaceOptions {
                        admission: Some(admission.token()),
                        ..Default::default()
                    },
                    admitted,
                )
                .await
        } else {
            session
                .submit_with_admission(content, Vec::new(), None, Some(admission.token()), admitted)
                .await
        }
    }

    pub(super) async fn hold_business_prompt_admission(
        &self,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, pl_acp::session::Error> {
        if self.has_parent_report_delivery() {
            self.prompt_admission
                .try_lock()
                .map_err(|_| pl_acp::session::Error::Busy)
        } else {
            Ok(self.prompt_admission.lock().await)
        }
    }

    pub(super) fn continuation_changes(
        &self,
    ) -> watch::Receiver<Option<continuation::ParkActivity>> {
        self.continuation.changes()
    }

    pub(super) async fn association_published(&self) -> bool {
        let owned = self.owned.lock().await;
        owned.association.is_none()
    }

    /// Order a title directory write against this exact generation's close.
    pub(super) async fn title_update_admission(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let gate = tokio::select! {
            biased;
            () = self.cancellation.cancelled() => return None,
            gate = self.association_gate.lock() => gate,
        };
        let snapshot = self.session().ok()?.snapshot().await.ok()?;
        (snapshot.ready && !snapshot.closing && !self.cancellation.is_cancelled()).then_some(gate)
    }

    /// Observe only the latest title from the original typed SDK state. The
    /// protocol driver and content observer never await directory publication.
    pub(super) async fn start_title_projection(
        self: &Arc<Self>,
        events: crate::studio::StudioDirectoryState,
        thread_id: String,
        reference: AcpSessionReference,
        mut changes: watch::Receiver<Option<SessionTitleUpdate>>,
    ) {
        let _gate = self.association_gate.lock().await;
        if self.cancellation.is_cancelled() {
            return;
        }
        let close = self.cancellation.clone();
        let resources = Arc::downgrade(self);
        let mut owned = self.owned.lock().await;
        debug_assert!(
            owned.title_join.is_none(),
            "title projection belongs to one preparation"
        );
        owned.title_join = Some(tokio::spawn(async move {
            loop {
                let update = changes.borrow_and_update().clone();
                if let Some(update) = update {
                    let Some(resources) = resources.upgrade() else {
                        break;
                    };
                    let Some(_gate) = resources.title_update_admission().await else {
                        break;
                    };
                    if resources.association_published().await {
                        events
                            .record_acp_pushed_title(&thread_id, &reference, pushed_title(&update))
                            .await;
                    }
                }
                tokio::select! {
                    biased;
                    () = close.cancelled() => break,
                    result = changes.changed() => if result.is_err() { break; },
                }
            }
        }));
    }

    pub(crate) async fn prepare_host_mcp(&self, launch: HostMcpLaunch) -> Result<OpenSetup> {
        let HostMcpLaunch {
            host,
            caller,
            is_root,
            frontend,
            mut instructions,
            history,
            catalog,
            bus,
        } = launch;
        let _preparation = self.host_preparation.lock().await;
        ensure!(
            !self.cancellation.is_cancelled(),
            "ACP Host MCP preparation was closed"
        );
        ensure!(
            self.host_mcp.lock().is_none(),
            "ACP Host MCP was already prepared"
        );
        // Launch owns its partial resources until this guard parks them, including on drop.
        // The transport token is already a child of the member's cancellation.
        let mut preparation = HostPreparation {
            resources: self,
            service: Some(HostMcp::pending(
                host,
                caller,
                self.cancellation.clone(),
                catalog,
                bus,
            )),
            frontend,
        };
        let service = preparation
            .service
            .as_mut()
            .expect("attached Host MCP owner");
        let definition = service
            .launch(
                is_root,
                preparation.frontend.as_ref().map(AsRef::as_ref),
                self.workspace_tools.get().cloned(),
                self.workflow_plan.get().cloned(),
                Some(history),
                Some(self),
            )
            .await?;
        let _admission = self.lock_close();
        ensure!(
            !self.cancellation.is_cancelled(),
            "ACP Host MCP preparation was closed"
        );
        self.mounted_mcp
            .set(MountedHostMcp {
                injected: AtomicBool::new(true),
                transport: match &definition {
                    sdk::McpServer::Http(_) => Some("http"),
                    sdk::McpServer::Stdio(_) => Some("stdio"),
                    _ => None,
                },
                tool_count: service.tool_count(),
                calls: service.observed_counter(),
                sensitive_values: MountedHostMcp::sensitive_values(&definition),
            })
            .map_err(|_| anyhow::anyhow!("ACP Host MCP metrics already bound"))?;
        service.append_tool_instructions(&mut instructions);
        let decisions = self.permission_decisions.clone();
        let permission_policy = self.permission_policy.clone();
        Ok(OpenSetup {
            mcp_servers: vec![definition],
            permission_policy,
            instructions: Some(instructions),
            project_observed_tool_call: Some(interaction_projection::project_tool_calls(
                self.workflow_plan.get().map(Arc::downgrade),
                service.ordinary_task_observation(),
            )),
            on_permission_cancelled: Some(Box::new(move |id| {
                decisions.record(id, TerminalPermission::Cancelled);
            })),
            on_host_context: Some(self.host_context_observer()),
        })
    }

    pub(in crate::studio::runtime) fn attach_program_owner(
        &self,
        owner: any_agent::thread::AgentHost,
    ) -> Result<()> {
        let _admission = self.lock_close();
        if self.cancellation.is_cancelled() {
            owner.request_shutdown();
            anyhow::bail!("ACP Program preparation was closed");
        }
        self.program_owner
            .set(owner)
            .map_err(|_| anyhow::anyhow!("ACP Program owner already attached"))
    }

    pub(in crate::studio::runtime) fn attach_catalog_installer(
        &self,
        installer: tokio::task::AbortHandle,
    ) -> Result<()> {
        let _admission = self.lock_close();
        if self.cancellation.is_cancelled() {
            installer.abort();
            anyhow::bail!("ACP catalog installation was closed");
        }
        self.installer_abort
            .set(installer)
            .map_err(|_| anyhow::anyhow!("ACP catalog installer already attached"))
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn program_history_for_test(
        &self,
    ) -> Option<Arc<crate::studio::storage::thread_writer::HistoryChannel>> {
        self.host_mcp.lock().as_ref()?.program.history.clone()
    }

    pub(crate) async fn host_mcp_frontend(&self) -> Result<crate::host_mcp_assets::HostMcpAsset> {
        let account = self
            .owned
            .lock()
            .await
            .account
            .as_ref()
            .map(|lease| Arc::clone(lease.account()))
            .context("ACP account is not attached")?;
        account.frontend().await
    }

    pub(crate) async fn host_mcp_status(&self) -> serde_json::Value {
        let summary = self.host_mcp_summary();
        serde_json::json!({
            "injected": summary.injected,
            "observedToolCalls": summary.observed_tool_calls,
        })
    }

    pub(super) fn host_mcp_summary(&self) -> AcpHostMcpSummary {
        let mounted = self.mounted_mcp.get();
        AcpHostMcpSummary {
            injected: mounted.is_some_and(|mcp| mcp.injected.load(Ordering::Acquire)),
            transport: mounted.and_then(|mcp| mcp.transport).map(str::to_owned),
            tool_count: mounted.map(|mcp| mcp.tool_count),
            observed_tool_calls: mounted.map_or(0, |mcp| mcp.calls.load(Ordering::Acquire)),
        }
    }

    pub(super) fn host_mcp_sensitive_values(&self) -> &[String] {
        self.mounted_mcp
            .get()
            .map_or(&[], |mcp| mcp.sensitive_values.as_slice())
    }

    pub(super) fn host_context_observer(&self) -> pl_acp::session::OnHostContext {
        let states = self.turn_host_states.clone();
        Box::new(move |event| {
            states.lock().observe(event);
        })
    }

    pub(super) fn retain_host_state_on_admission(
        &self,
        host_state: Option<AcpLatestTurnHostState>,
    ) -> impl FnOnce(RunId) + Send + 'static {
        let states = self.turn_host_states.clone();
        move |run| {
            let Some(mut host_state) = host_state else {
                return;
            };
            host_state.run_sequence = Some(run.sequence);
            let mut states = states.lock();
            if states.selected != Some(run) {
                return;
            }
            states.selected = None;
            states.pending = Some((run, host_state));
        }
    }

    pub(super) fn update_ready_lsp_languages(
        &self,
        languages: &std::collections::BTreeMap<String, bool>,
    ) -> std::collections::BTreeSet<String> {
        let mut retained = self.ready_lsp_languages.lock();
        crate::context_preparation::update_ready_lsp_languages(languages, &mut retained)
    }

    pub(super) fn latest_turn_host_state(
        &self,
        max_admitted_seq: u64,
    ) -> Option<AcpLatestTurnHostState> {
        // Admission and snapshot_with take the SDK state lock before this lock.
        // Bound this read by the run visible in that SDK snapshot.
        self.turn_host_states
            .lock()
            .recent
            .iter()
            .find(|state| {
                state
                    .run_sequence
                    .is_some_and(|seq| seq <= max_admitted_seq)
            })
            .cloned()
    }

    /// Observes original completion positions, never the UI's content stream.
    pub(crate) async fn start_result_delivery(
        self: &Arc<Self>,
        delivery: AcpReportDelivery,
    ) -> Result<()> {
        let mut owned = self.owned.lock().await;
        let _admission = self.lock_close();
        ensure!(
            !self.cancellation.is_cancelled(),
            "ACP result delivery is closed"
        );
        self.report_delivery
            .set(delivery)
            .map_err(|_| anyhow::anyhow!("ACP report delivery already bound"))?;
        let session = self.session()?.clone();
        let mut changes = session.completion_changes();
        let retry = self.report_retry.clone();
        let resources = Arc::downgrade(self);
        owned.report_join = Some(tokio::spawn(async move {
            let mut observed = 0;
            let mut retry_requested = false;
            loop {
                if let Ok(snapshot) = session.snapshot().await
                    && let Some(completed) = snapshot.last_completed
                    && (completed.completion_sequence > observed || retry_requested)
                    && let Some(resources) = resources.upgrade()
                {
                    observed = completed.completion_sequence;
                    let _ = resources.deliver_report(completed).await;
                }
                retry_requested = tokio::select! {
                    biased;
                    changed = changes.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        false
                    }
                    () = retry.notified() => true,
                };
            }
        }));
        Ok(())
    }

    pub(super) async fn observe(&self, mut request: OpenRequest) -> Result<Option<Observer>> {
        let mut owned = self.owned.lock().await;
        ensure!(
            self.session.get().is_none() && !self.cancellation.is_cancelled(),
            "ACP preparation already initialized or closed"
        );
        request.cleanup = self.sdk_cleanup.clone();
        self.protocol_cwd
            .set(request.cwd.clone())
            .map_err(|_| anyhow::anyhow!("ACP protocol cwd already bound"))?;
        let (session, observer, driver) = if self.opens_headless {
            let (session, driver) = pl_acp::session::headless_channel(request);
            (session, None, driver)
        } else {
            let (session, observer, driver) = pl_acp::session::channel(request);
            (session, Some(observer), driver)
        };
        if let Some(owner) = self.workflow_plan.get() {
            owner.bind_session(session.clone())?;
        }
        self.session
            .set(session)
            .map_err(|_| anyhow::anyhow!("ACP preparation already initialized"))?;
        owned.driver = Some(driver);
        Ok(observer)
    }

    /// Called only by the already registered preparation task. Never race spawn
    /// against cancellation by dropping its future: every returned worker is retained.
    pub(super) async fn start(
        self: &Arc<Self>,
        account: Arc<AccountConnection>,
        protocol: pl_acp::connection::Connection,
        usage: WorkspaceUsageLease,
    ) -> Result<()> {
        let mut owned = self.owned.lock().await;
        ensure!(
            owned.driver.is_some() && owned.join.is_none(),
            "ACP preparation already started"
        );
        ensure!(
            !self.cancellation.is_cancelled(),
            "ACP preparation cancelled"
        );
        owned.usage = Some(usage);
        let lease = account.attach(self)?;
        owned.account = Some(lease);
        let driver = owned.driver.take().context("ACP driver already consumed")?;
        let cancellation = self.cancellation.clone();
        let session = self.session()?.clone();
        owned.join = Some(tokio::spawn(async move {
            let drive = driver.run(protocol);
            tokio::pin!(drive);
            tokio::select! {
                result = &mut drive => result,
                () = cancellation.cancelled() => {
                    // Keep polling the original driver while admitting its own close command.
                    let close = session.close();
                    tokio::pin!(close);
                    tokio::select! { result = &mut drive => return result, _ = &mut close => {} }
                    drive.await
                }
            }
        }));
        Ok(())
    }

    pub(crate) async fn interrupt_run(
        &self,
        run: pl_acp::session::RunId,
    ) -> Result<(), pl_acp::session::Error> {
        use pl_acp::session::Error;
        let _admission = self.prompt_admission.lock().await;
        let session = self.session().map_err(|_| Error::NotReady)?;
        let active = session.snapshot().await?.active_run;
        if active.is_none()
            && let Some(stop) = self.begin_park_stop(run)
        {
            let result = stop_external_run_scope(self.program_owner.get().cloned(), run).await;
            stop.finish(&result);
            return result;
        }
        let result = session
            .interrupt_with_cleanup(
                run,
                Some(Box::pin(stop_external_run_scope(
                    self.program_owner.get().cloned(),
                    run,
                ))),
            )
            .await;
        match result {
            Ok(()) if active == Some(run) => {
                self.continuation.revoke_origin(run);
                Ok(())
            }
            Err(Error::Stale)
                if session
                    .snapshot_with(|snapshot| snapshot.active_run.is_none())
                    .1 =>
            {
                // The original prompt can end naturally between reading it
                // and the stop command. It is still the same park target.
                let Some(stop) = self.begin_park_stop(run) else {
                    return Err(Error::Stale);
                };
                let result = stop_external_run_scope(self.program_owner.get().cloned(), run).await;
                stop.finish(&result);
                result
            }
            result => result,
        }
    }

    pub(super) fn replacement_options(
        &self,
        run: pl_acp::session::RunId,
        client_input_id: Option<String>,
        admission: Option<pl_acp::session::UserPromptAdmission>,
    ) -> pl_acp::session::ReplaceOptions {
        pl_acp::session::ReplaceOptions {
            client_input_id,
            admission,
            cancel_cleanup: Some(Box::pin(stop_external_run_scope(
                self.program_owner.get().cloned(),
                run,
            ))),
        }
    }

    pub(crate) fn cancel(&self) {
        let _admission = self.lock_close();
        self.cancel_admission();
    }

    fn cancel_admission(&self) {
        self.cancellation.cancel();
        self.continuation.revoke();
        self.permission_decisions.clear();
        if let Some(owner) = self.program_owner.get() {
            owner.request_shutdown();
        }
        if let Some(installer) = self.installer_abort.get() {
            installer.abort();
        }
        if let Some(host) = self.host_mcp.lock().as_ref() {
            host.request_shutdown();
        }
        // Producer admission and the catalog installer close with the same cancellation that
        // stops new work; the ordered join happens in the close path.
        self.mcp.cancel_producers();
        if let Some(tools) = self.workspace_tools.get() {
            tools.stop();
        }
    }

    /// The slot owned by this physical member; only this instance may attach its MCP owner.
    pub(in crate::studio) fn mcp_slot(&self) -> &ThreadMcpSlot {
        &self.mcp
    }

    /// The workspace authors this member installed before its MCP generation was prepared.
    pub(in crate::studio) fn workspace_tools(
        &self,
    ) -> Option<Arc<super::super::acp_workspace_tools::WorkspaceTools>> {
        self.workspace_tools.get().cloned()
    }

    /// Binds the factory that publishes and later closes this member's MCP owner.
    pub(in crate::studio) fn attach_mcp_owner(
        &self,
        factory: StudioThreadFactory,
        publish: impl FnOnce(),
    ) -> Result<()> {
        let _admission = self.lock_close();
        ensure!(
            !self.cancellation.is_cancelled(),
            "ACP upstream MCP preparation closed"
        );
        self.mcp_factory
            .set(factory)
            .map_err(|_| anyhow::anyhow!("ACP member already holds an upstream MCP owner"))?;
        publish();
        Ok(())
    }

    pub(super) async fn answer_permission(
        &self,
        id: pl_acp::session::PermissionId,
        option: Option<sdk::PermissionOptionId>,
        remember_for_session: bool,
        tool_decision: Option<PermissionDecision>,
    ) -> Result<(), pl_acp::session::Error> {
        let decisions = self.permission_decisions.clone();
        self.session()
            .map_err(|_| pl_acp::session::Error::NotReady)?
            .answer_permission_with_receipt(id, option, remember_for_session, move |wire| {
                use pl_acp::session::AcceptedPermission::Selected;
                use sdk::PermissionOptionKind::{AllowAlways, AllowOnce, RejectAlways, RejectOnce};
                // Only the tool path may deliberately use wire cancellation
                // to refuse a permission that offers no one-shot rejection.
                let terminal = match (tool_decision, wire) {
                    (Some(decision), _) => TerminalPermission::Resolved(decision),
                    (None, Selected(AllowOnce | AllowAlways)) => {
                        TerminalPermission::Resolved(PermissionDecision {
                            approved: true,
                            reason: None,
                        })
                    }
                    (None, Selected(RejectOnce | RejectAlways)) => {
                        TerminalPermission::Resolved(PermissionDecision {
                            approved: false,
                            reason: None,
                        })
                    }
                    (None, _) => TerminalPermission::Cancelled,
                };
                decisions.record(id, terminal);
            })
            .await
    }

    pub(in crate::studio::runtime) fn replay_permission(
        &self,
        id: pl_acp::session::PermissionId,
        decision: Option<&PermissionDecision>,
    ) -> Result<crate::InteractionStatus> {
        self.permission_decisions.replay(id, decision)
    }

    pub(in crate::studio::runtime) fn replay_host_interaction(
        &self,
        id: &str,
        answer: Option<&crate::AcpHostInteractionAnswer>,
    ) -> Result<Option<crate::InteractionStatus>> {
        // The workflow owner already keeps a bounded, canonical decision record
        // for each host interaction and retains secret answers only in memory.
        ensure!(!self.cancellation.is_cancelled(), "ACP session is closed");
        self.workflow_plan
            .get()
            .context("ACP workflow owner is unavailable")?
            .replay_interaction(id, answer)
    }

    pub(in crate::studio::runtime) async fn retain_workspace_tools(
        &self,
        tools: Arc<super::super::acp_workspace_tools::WorkspaceTools>,
        usage: WorkspaceUsageLease,
    ) -> Result<()> {
        let mut owned = self.owned.lock().await;
        let _admission = self.lock_close();
        ensure!(
            !self.cancellation.is_cancelled(),
            "ACP workspace preparation closed"
        );
        self.workspace_tools
            .set(tools)
            .map_err(|_| anyhow::anyhow!("ACP tools already prepared"))?;
        owned.usage = Some(usage);
        self.obligations.store(true, Ordering::Release);
        Ok(())
    }

    pub(in crate::studio::runtime) fn retain_workflow_plan(
        &self,
        owner: Arc<super::AcpWorkflowPlanOwner>,
    ) -> Result<()> {
        let _admission = self.lock_close();
        ensure!(
            !self.cancellation.is_cancelled(),
            "ACP workflow preparation closed"
        );
        self.workflow_plan
            .set(owner)
            .map_err(|_| anyhow::anyhow!("ACP workflow plan owner already prepared"))?;
        Ok(())
    }

    pub(in crate::studio::runtime) fn workflow_snapshot(
        &self,
    ) -> Option<crate::protocol::AcpWorkflowStateSnapshot> {
        self.workflow_plan.get().map(|wp| wp.snapshot())
    }

    pub(in crate::studio::runtime) fn subscribe_workflow(
        &self,
    ) -> Option<watch::Receiver<Option<crate::protocol::AcpWorkflowStateSnapshot>>> {
        self.workflow_plan.get().map(|wp| wp.subscribe())
    }

    pub(crate) fn has_obligations(&self) -> bool {
        self.obligations.load(Ordering::Acquire)
    }

    pub(super) async fn retain_remote_claim(
        &self,
        claim: pl_studio_session::directory_state::AcpRemoteSessionClaim,
    ) {
        self.owned.lock().await.remote_claim = Some(claim);
    }

    pub(super) async fn retain_association(
        &self,
        events: crate::studio::StudioDirectoryState,
        session: crate::studio::records::SessionDirectoryRecord,
        agent: crate::studio::records::AgentDirectoryRecord,
        baseline: Option<(
            crate::studio::records::SessionDirectoryRecord,
            crate::studio::records::AgentDirectoryRecord,
        )>,
    ) {
        let mut owned = self.owned.lock().await;
        owned.association = Some(Association {
            events,
            session,
            agent,
            baseline,
        });
        self.obligations.store(true, Ordering::Release);
    }

    pub(super) async fn settle_association(self: &Arc<Self>) -> Result<()> {
        let _gate = self.association_gate.lock().await;
        self.publish_association().await
    }

    async fn publish_association(self: &Arc<Self>) -> Result<()> {
        let association = self.owned.lock().await.association.clone();
        if let Some(Association {
            events,
            mut session,
            agent,
            baseline,
        }) = association
        {
            let activity_source = agent.clone();
            if agent.parent_agent_id.is_some() {
                if let Some((_, agent_base)) = baseline {
                    events.commit_agent_update(agent_base, agent).await?;
                } else {
                    events
                        .commit_directory(
                            pl_studio_storage::studio_store::directory::DirectoryDelta {
                                agent_upserts: vec![agent],
                                ..Default::default()
                            },
                        )
                        .await?;
                }
            } else if let Some((session_base, agent_base)) = baseline {
                events.commit_session_update(session_base, session).await?;
                events.commit_agent_update(agent_base, agent).await?;
            } else {
                // A draft may receive its peer title before the user sends any input.
                // The first directory cut can carry it without opening a second observer.
                if !self.cancellation.is_cancelled()
                    && let Ok(sdk) = self.session()
                    && let Some(update) = sdk.title_changes().borrow().as_ref()
                    && let Some(metadata) = session.acp_title.as_mut()
                {
                    metadata.peer = Some(pushed_title(update));
                }
                events
                    .commit_directory(pl_studio_storage::studio_store::directory::DirectoryDelta {
                        session_upserts: vec![session],
                        agent_upserts: vec![agent],
                        ..Default::default()
                    })
                    .await?;
            }
            let mut owned = self.owned.lock().await;
            owned.remote_claim.take();
            if !self.cancellation.is_cancelled()
                && let Some(session) = self.session.get()
            {
                let session = session.clone();
                let mut changes = session.activity_changes();
                let mut completions = session.completion_changes();
                let mut workflow = self.subscribe_workflow();
                let mut interaction = self
                    .workflow_plan
                    .get()
                    .map(|owner| owner.subscribe_interaction_wake());
                let mut continuation = self.continuation_changes();
                let close = self.cancellation.clone();
                let resources = Arc::downgrade(self);
                let initial = session
                    .snapshot_with(|snapshot| self.directory_activity_at(snapshot))
                    .1;
                self.activity_updates.send_replace(());
                let observation = events.attach_acp_activity_with_requests(
                    &activity_source,
                    self.instance,
                    initial.activity,
                    initial.has_work,
                    initial.requests,
                );
                owned.activity_join = Some(tokio::spawn(async move {
                    loop {
                        {
                            let Some(resources) =
                                resources.upgrade().filter(|_| !close.is_cancelled())
                            else {
                                break;
                            };
                            let activity = session
                                .snapshot_with(|snapshot| resources.directory_activity_at(snapshot))
                                .1;
                            if let Some(observation) = &observation {
                                observation.update_with_requests(
                                    activity.activity,
                                    activity.has_work,
                                    activity.requests,
                                );
                            }
                            // This is invalidation, not retained business data.
                            // A fresh observer may have seen an intermediate
                            // cut even when the directory never published it.
                            resources.activity_updates.send_replace(());
                        }
                        tokio::select! {
                            biased;
                            () = close.cancelled() => break,
                            result = changes.changed() => if result.is_err() { break; },
                            result = completions.changed() => if result.is_err() { break; },
                            result = continuation.changed() => if result.is_err() { break; },
                            result = async {
                                match interaction.as_mut() {
                                    Some(changes) => changes.changed().await,
                                    None => std::future::pending().await,
                                }
                            } => if result.is_err() { interaction = None; },
                            result = async {
                                match workflow.as_mut() {
                                    Some(changes) => changes.changed().await,
                                    None => std::future::pending().await,
                                }
                            } => if result.is_err() { workflow = None; },
                        }
                    }
                }));
            }
            owned.association = None;
        }
        Ok(())
    }
}

struct HostPreparation<'a> {
    resources: &'a AcpResources,
    service: Option<HostMcp>,
    frontend: Option<crate::host_mcp_assets::HostMcpAsset>,
}

impl Drop for HostPreparation<'_> {
    fn drop(&mut self) {
        let mut slot = self.resources.host_mcp.lock();
        if self.resources.cancellation.is_cancelled()
            && let Some(service) = &self.service
        {
            service.request_shutdown();
        }
        *slot = self.service.take();
        *self.resources.mcp_frontend.lock() = self.frontend.take();
    }
}

async fn stop_external_run_scope(
    owner: Option<any_agent::thread::AgentHost>,
    run: pl_acp::session::RunId,
) -> Result<(), pl_acp::session::Error> {
    if let Some(owner) = owner {
        owner
            .stop_external_scope(format!("acp:{}:{}", run.instance, run.sequence))
            .await
            .map_err(|error| pl_acp::session::Error::Preparation(error.to_string()))?;
    }
    Ok(())
}

fn pushed_title(update: &SessionTitleUpdate) -> AcpPeerTitle {
    let title = match update {
        SessionTitleUpdate::Clear => None,
        SessionTitleUpdate::Set(title) => {
            let title = title.trim();
            (!title.is_empty()).then(|| title.to_owned())
        }
    };
    AcpPeerTitle::Pushed { title }
}

impl Drop for AcpResources {
    fn drop(&mut self) {
        self.cancel();
        // Final cancellation fence only. Normal close always joins in place above.
        if let Some(join) = &self.owned.get_mut().join {
            join.abort();
        }
        if let Some(report) = &self.owned.get_mut().report_join {
            report.abort();
        }
        if let Some(title) = &self.owned.get_mut().title_join {
            title.abort();
        }
        if let Some(activity) = &self.owned.get_mut().activity_join {
            activity.abort();
        }
        if let Some(measurement) = &self.owned.get_mut().measurement_join {
            measurement.abort();
        }
        if let Some(wakeup) = &self.owned.get_mut().interaction_wakeup_join {
            wakeup.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn references_without_injected_host_mcp_never_send_plain_text() -> anyhow::Result<()> {
        use crate::acp_transport_fixture::AcpTransportFixture as Fixture;
        let fixture = Fixture::new("composer-submit").await?;
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let runtime = &fixture.runtime;
        let resources = runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(open.target.session_id.clone())?)
            .context("owner")?
            .resident_acp(&open.target.thread_id)?
            .context("resources")?;
        let injected = &resources.mounted_mcp.get().context("mounted")?.injected;
        injected.store(false, Ordering::Release);
        let result = runtime
            .acp()
            .submit_composer_request(crate::AcpSubmitComposerRequest {
                target: open.target,
                operation_id: "requires-mcp".into(),
                text: "never send as plain text".into(),
                attachments: vec![],
                session_references: vec![crate::SessionReference {
                    thread_id: "source".into(),
                    title: "source".into(),
                    workspace_id: fixture.workspace.id.clone(),
                }],
                expected_active_run: None,
            })
            .await;
        injected.store(true, Ordering::Release);
        let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
        runtime.shutdown_runtime().await?;
        assert!(!calls.lines().any(|call| call == "session/prompt"));
        assert!(result.unwrap_err().message.contains("Host MCP"));
        Ok(())
    }

    #[test]
    fn host_mcp_definition_retains_only_nonempty_sensitive_values() {
        let http = sdk::McpServer::Http(
            sdk::McpServerHttp::new("anywork", "http://localhost/mcp").headers(vec![
                sdk::HttpHeader::new("Authorization", "bEaReR token"),
                sdk::HttpHeader::new("X-Token", "token"),
                sdk::HttpHeader::new("X-Empty", ""),
            ]),
        );
        assert_eq!(
            MountedHostMcp::sensitive_values(&http),
            ["http://localhost/mcp", "bEaReR token", "token"]
        );

        let stdio =
            sdk::McpServer::Stdio(sdk::McpServerStdio::new("anywork", "/helper").env(vec![
                sdk::EnvVariable::new(pl_studio_mcp::IPC_ENDPOINT_ENV, "a-local-endpoint"),
                sdk::EnvVariable::new(pl_studio_mcp::IPC_CAPABILITY_ENV, "capability"),
                sdk::EnvVariable::new("EMPTY_TEST_VALUE", ""),
            ]));
        assert_eq!(
            MountedHostMcp::sensitive_values(&stdio),
            ["a-local-endpoint", "capability"]
        );
    }

    pub(super) fn test_resources() -> Arc<AcpResources> {
        let (_, publication) = tokio::sync::watch::channel(Some(Ok(())));
        AcpResources::new(
            "status-workspace".into(),
            AcpAccountSummary {
                id: "test".into(),
                display_name: "Test".into(),
                service_kind: "custom",
            },
            super::super::AcpSessionCompletion { publication },
            false,
            AutomaticPermissionPolicy::AllowAll,
            None,
        )
    }

    #[test]
    fn latest_turn_host_state_is_bounded_by_snapshot_admission() {
        let resources = test_resources();
        for seq in 1..=3 {
            let run = RunId {
                instance: resources.instance,
                sequence: seq,
            };
            resources.host_context_observer()(HostContextEvent::Preparing {
                run,
                context: &mut vec![format!("turn {seq}").into()],
            });
            resources.retain_host_state_on_admission(Some(AcpLatestTurnHostState {
                content: format!("turn {seq}"),
                workflow_revision: None,
                run_sequence: None,
            }))(run);
            resources.host_context_observer()(HostContextEvent::Responded {
                run,
                received: true,
            });
            if seq == 1 {
                assert!(resources.latest_turn_host_state(0).is_none());
            }
        }
        assert!(resources.latest_turn_host_state(1).is_none());
        assert_eq!(
            resources.latest_turn_host_state(2).unwrap().content,
            "turn 2"
        );
        assert_eq!(
            resources.latest_turn_host_state(3).unwrap().run_sequence,
            Some(3)
        );
    }

    #[tokio::test]
    async fn mcp_status_does_not_wait_for_another_close_slot() {
        let resources = test_resources();
        let calls = Arc::new(AtomicU64::new(7));
        assert!(
            resources
                .mounted_mcp
                .set(MountedHostMcp {
                    injected: AtomicBool::new(true),
                    transport: Some("http"),
                    tool_count: 3,
                    calls: calls.clone(),
                    sensitive_values: vec!["fixture-secret".into()],
                })
                .is_ok()
        );
        let _closing_slot = resources.host_preparation.lock().await;
        let status = tokio::time::timeout(Duration::from_millis(100), resources.host_mcp_status())
            .await
            .expect("status must not wait for the HTTP shutdown slot");
        assert_eq!(status["observedToolCalls"], 7);
        assert_eq!(resources.host_mcp_sensitive_values(), ["fixture-secret"]);
        calls.store(8, Ordering::Release);
        let status = resources.host_mcp_status().await;
        assert_eq!(
            status["observedToolCalls"], 8,
            "read the original counter, not a copied snapshot"
        );
    }
}
