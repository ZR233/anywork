//! Per-agent ACP Workflow and Plan ownership, atomic persistence, and state push.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result, ensure};
use pl_tool_plan::{
    Plan, PlanActor, PlanHistoryArgs, PlanHistoryResponse, PlanHost, PlanNextResponse, PlanRecord,
    PlanSnapshot, PlanState, PlanTransitionArgs, PlanTransitionCommand, PlanTransitionOutcome,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio_util::sync::CancellationToken;

use crate::mode::{SavedThreadMode, ThreadModeId, ThreadModeManager};
use crate::plan_tool::AgentSessionPlanRuntimeSnapshot;
use crate::protocol::{
    AcpLatestTurnHostState, AcpPendingInteraction, AcpWorkflowStateSnapshot, AgentModeSummary,
};
use crate::studio::thread_projection::workflow_graph_from_saved_mode;
use crate::workflow_tool::machine::{
    RestartInput, TransitionInput, WorkflowMachine, WorkflowOperation,
};
use crate::workflow_tool::{
    WorkflowSessionState, archive_workflow_for_mode_change, reconcile_workflow_for_turn,
};

mod interaction;
mod persistence;

pub(in crate::studio::runtime) use interaction::{
    AcpInteractionRun, AcpPlanConfirmation, InteractionStatus,
};
use interaction::{InteractionRecord, WakeClaim};

const WORKFLOW_FILE_NAME: &str = "acp-workflow.json";
const PLAN_FILE_NAME: &str = "acp-plan.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedAcpWorkflow {
    mode_id: ThreadModeId,
    saved_mode: SavedThreadMode,
    state: WorkflowSessionState,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct AcpWorkflowPlanError(pub String);

#[derive(Debug, Clone)]
pub(crate) struct AcpPlanToolContext {
    pub call_id: String,
    pub turn_id: String,
    pub now_ms: i64,
}

struct AcpWorkflowStateInner {
    workflow: Option<PersistedAcpWorkflow>,
    plan: PlanRecord,
    interactions: Vec<InteractionRecord>,
    wake_claim: Option<WakeClaim>,
    unconfirmed_write: Option<Box<UnconfirmedWrite>>,
}

impl AcpWorkflowStateInner {
    fn ensure_confirmed(&self) -> Result<()> {
        ensure!(
            self.unconfirmed_write.is_none(),
            "ACP state has a write awaiting confirmation"
        );
        Ok(())
    }

    fn active_interaction(&self) -> Option<&InteractionRecord> {
        self.interactions
            .last()
            .filter(|record| record.is_pending())
    }

    fn pending_interaction(&self) -> Option<AcpPendingInteraction> {
        self.active_interaction().map(|record| record.view.clone())
    }
}

/// Owns the per-agent ACP `Plan` state machine and (for root) the selected Thread Mode +
/// workflow state machine, independently of Native catalog `session.native_mode`.
pub(crate) struct AcpWorkflowPlanOwner {
    thread_id: String,
    is_root: bool,
    resources_dir: PathBuf,
    thread_modes: ThreadModeManager,
    inner: Arc<Mutex<AcpWorkflowStateInner>>,
    /// Shared by the owner task that writes, commits memory, and notifies.
    /// Caller cancellation abandons only the wait, not this transaction.
    persist_gate: Arc<AsyncMutex<()>>,
    persistence_closed: CancellationToken,
    #[cfg(test)]
    fail_after_install: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    block_install_confirmation: Arc<std::sync::atomic::AtomicBool>,
    updates: watch::Sender<Option<AcpWorkflowStateSnapshot>>,
    interaction_wakes: watch::Sender<u64>,
    session: OnceLock<pl_acp::session::Session>,
}

impl std::fmt::Debug for AcpWorkflowPlanOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpWorkflowPlanOwner")
            .field("thread_id", &self.thread_id)
            .field("is_root", &self.is_root)
            .finish_non_exhaustive()
    }
}

impl AcpWorkflowPlanOwner {
    /// Initializes or restores per-agent workflow and plan state from `resources_dir`.
    pub(crate) async fn load_or_init(
        thread_id: String,
        is_root: bool,
        resources_dir: PathBuf,
        thread_modes: ThreadModeManager,
        requested_mode: Option<ThreadModeId>,
    ) -> Result<Arc<Self>> {
        let plan_path = resources_dir.join(PLAN_FILE_NAME);
        let interaction::PersistedAcpPlan { plan, interactions } =
            interaction::PersistedAcpPlan::load(&plan_path, &thread_id, is_root).await?;

        let mut initial_workflow_created = false;
        let workflow = if is_root {
            let wf_path = resources_dir.join(WORKFLOW_FILE_NAME);
            if tokio::fs::try_exists(&wf_path).await? {
                let bytes = tokio::fs::read(&wf_path).await?;
                let mut persisted: PersistedAcpWorkflow = serde_json::from_slice(&bytes)
                    .with_context(|| {
                        format!("decode ACP workflow state `{}`", wf_path.display())
                    })?;
                if let Some(replacement) = persisted.mode_id.legacy_builtin_replacement()
                    && let Some(auto_mode) = thread_modes.snapshot().mode(&replacement)
                {
                    persisted.mode_id = replacement;
                    persisted.saved_mode = SavedThreadMode::capture(&auto_mode, None);
                    initial_workflow_created = true;
                }
                Some(persisted)
            } else {
                let resolved_mode_id = requested_mode
                    .map(|id| id.legacy_builtin_replacement().unwrap_or(id))
                    .unwrap_or_else(ThreadModeId::auto);
                let catalog = thread_modes.snapshot();
                let registered = catalog
                    .mode(&resolved_mode_id)
                    .or_else(|| catalog.mode(&ThreadModeId::auto()))
                    .context("requested or built-in auto Thread Mode is unavailable")?;
                let saved_mode = SavedThreadMode::capture(&registered, None);
                initial_workflow_created = true;
                Some(PersistedAcpWorkflow {
                    mode_id: saved_mode.definition.id.clone(),
                    saved_mode,
                    state: WorkflowSessionState::default(),
                })
            }
        } else {
            None
        };

        let (updates, _) = watch::channel(None);
        let owner = Arc::new(Self {
            thread_id,
            is_root,
            resources_dir,
            thread_modes,
            inner: Arc::new(Mutex::new(AcpWorkflowStateInner {
                workflow,
                plan,
                interactions,
                wake_claim: None,
                unconfirmed_write: None,
            })),
            persist_gate: Arc::new(AsyncMutex::new(())),
            persistence_closed: CancellationToken::new(),
            #[cfg(test)]
            fail_after_install: Arc::default(),
            #[cfg(test)]
            block_install_confirmation: Arc::default(),
            updates,
            interaction_wakes: watch::channel(0).0,
            session: OnceLock::new(),
        });
        if initial_workflow_created {
            owner.persist_workflow().await?;
        }
        let initial_snapshot = owner.snapshot();
        owner.updates.send_replace(Some(initial_snapshot));
        Ok(owner)
    }

    /// Reads a root ACP thread's workflow graph directly from disk without activating the session.
    pub(crate) async fn read_cold_graph(
        resources_dir: &Path,
        thread_modes: &ThreadModeManager,
    ) -> Result<Option<crate::workflow_tool::WorkflowRuntimeGraphSnapshot>> {
        if let Some(persisted) = Self::read_saved_workflow(resources_dir).await? {
            let deleted = thread_modes
                .snapshot()
                .mode(&persisted.saved_mode.definition.id)
                .is_none();
            return Ok(workflow_graph_from_saved_mode(
                &persisted.saved_mode,
                deleted,
            ));
        }
        let catalog = thread_modes.snapshot();
        if let Some(auto) = catalog.mode(&ThreadModeId::auto()) {
            return Ok(
                crate::studio::thread_projection::workflow_graph_from_definition(
                    &auto.definition(),
                    false,
                ),
            );
        }
        Ok(None)
    }

    async fn read_saved_workflow(resources_dir: &Path) -> Result<Option<PersistedAcpWorkflow>> {
        let path = resources_dir.join(WORKFLOW_FILE_NAME);
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).with_context(|| {
                format!("decode cold ACP workflow `{}`", path.display())
            })?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => {
                Err(error).with_context(|| format!("read cold ACP workflow `{}`", path.display()))
            }
        }
    }

    pub(super) async fn read_cold_mode(resources_dir: &Path) -> Result<Option<AgentModeSummary>> {
        Ok(Self::read_saved_workflow(resources_dir)
            .await?
            .map(|saved| AgentModeSummary {
                mode_id: saved.mode_id.to_string(),
                display_name: Some(saved.saved_mode.definition.display_name),
            }))
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Option<AcpWorkflowStateSnapshot>> {
        self.updates.subscribe()
    }

    pub(super) fn bind_session(&self, session: pl_acp::session::Session) -> Result<()> {
        self.session
            .set(session)
            .map_err(|_| anyhow::anyhow!("ACP workflow session already bound"))
    }

    pub(crate) fn snapshot(&self) -> AcpWorkflowStateSnapshot {
        let modes = self.thread_modes.snapshot();
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::snapshot_locked(&guard, &modes)
    }

    fn snapshot_locked(
        guard: &AcpWorkflowStateInner,
        modes: &crate::mode::ThreadModeRegistrySnapshot,
    ) -> AcpWorkflowStateSnapshot {
        let plan_snapshot = Plan::from_record(guard.plan.clone())
            .unwrap_or_default()
            .snapshot();
        let plan = Some(AgentSessionPlanRuntimeSnapshot::from(&plan_snapshot));
        let pending_interaction = guard.pending_interaction();
        if let Some(wf) = &guard.workflow {
            let mode_deleted = modes.mode(&wf.mode_id).is_none();
            let mut run = wf
                .saved_mode
                .project_workflow_state(&wf.state, mode_deleted)
                .current_run;
            if let Some(r) = run.as_mut()
                && wf.state.revision > 0
                && r.visited_state_ids.is_empty()
            {
                r.visited_state_ids.push(r.current_state_id.clone());
            }
            let graph = workflow_graph_from_saved_mode(&wf.saved_mode, mode_deleted);
            AcpWorkflowStateSnapshot {
                mode_id: Some(wf.mode_id.clone()),
                mode_display_name: Some(wf.saved_mode.definition.display_name.clone()),
                run,
                graph,
                plan,
                pending_interaction,
            }
        } else {
            AcpWorkflowStateSnapshot {
                mode_id: None,
                mode_display_name: None,
                run: None,
                graph: None,
                plan,
                pending_interaction,
            }
        }
    }

    /// Reconciles workflow state before sending a prompt on an ACP root agent and builds
    /// an assistant-only `[Studio Host State]` context block without rewriting user text.
    pub(crate) async fn reconcile_run_for_turn(&self) -> Result<Option<AcpLatestTurnHostState>> {
        if !self.is_root {
            return Ok(None);
        }
        let now = crate::studio::unix_seconds();
        let thread_id = self.thread_id.clone();
        let modes = self.thread_modes.snapshot();
        self.commit_record(move |guard| {
            let plan_snapshot = Plan::from_record(guard.plan.clone())
                .unwrap_or_default()
                .snapshot();
            let Some(current) = guard.workflow.clone() else {
                return Ok(PreparedRecord::Ready(None));
            };
            let registered = current
                .saved_mode
                .registered()
                .map_err(|err| anyhow::anyhow!("invalid frozen ACP mode: {err}"))?;
            let before = current.state.clone();
            let next_state = reconcile_workflow_for_turn(
                Some(current.state.clone()),
                &registered.descriptor().id,
                registered.workflow_binding(),
                &thread_id,
                now,
            )
            .map_err(|err| anyhow::anyhow!("reconcile ACP workflow failed: {err}"))?
            .unwrap_or_default();
            let state_changed = next_state != before;
            let mut next = current;
            next.state = next_state;
            let block = AcpLatestTurnHostState {
                content: studio_host_state_block(&next, &plan_snapshot),
                workflow_revision: next.state.current_run.as_ref().map(|_| next.state.revision),
                run_sequence: None,
            };
            if !state_changed {
                return Ok(PreparedRecord::Ready(Some(block)));
            }
            write_workflow(&guard.plan, next, &modes, state_changed, Some(block))
        })
        .await
    }

    pub(crate) async fn set_mode(
        &self,
        mode_id: ThreadModeId,
        registered: &crate::mode::RegisteredThreadMode,
    ) -> Result<AcpWorkflowStateSnapshot> {
        ensure!(self.is_root, "only root ACP session owns workflow Mode");
        let now = crate::studio::unix_seconds();
        let modes = self.thread_modes.snapshot();
        let saved_mode = SavedThreadMode::capture(registered, None);
        let descriptor_id = registered.descriptor().id.clone();
        self.commit_record(move |guard| {
            ensure!(
                guard.active_interaction().is_none(),
                "Wait for the active ACP interaction before changing the Mode"
            );
            let previous_state = guard.workflow.as_ref().map(|wf| wf.state.clone());
            let next_state = archive_workflow_for_mode_change(previous_state, &mode_id, now)
                .map_err(|err| anyhow::anyhow!("archive ACP workflow on mode change: {err}"))?
                .unwrap_or_default();
            let workflow = PersistedAcpWorkflow {
                mode_id: descriptor_id,
                saved_mode,
                state: next_state,
            };
            let snapshot = AcpWorkflowPlanOwner::snapshot_locked(
                &AcpWorkflowStateInner {
                    workflow: Some(workflow.clone()),
                    plan: guard.plan.clone(),
                    interactions: Vec::new(),
                    wake_claim: None,
                    unconfirmed_write: None,
                },
                &modes,
            );
            write_workflow(&guard.plan, workflow, &modes, true, snapshot)
        })
        .await
    }

    pub(crate) async fn workflow_current_json(&self) -> Result<Value, AcpWorkflowPlanError> {
        let machine = self.workflow_machine()?;
        serde_json::to_value(machine.current_snapshot())
            .map_err(|error| AcpWorkflowPlanError(error.to_string()))
    }

    pub(crate) async fn workflow_next_json(&self) -> Result<Value, AcpWorkflowPlanError> {
        let machine = self.workflow_machine()?;
        serde_json::to_value(machine.next_snapshot())
            .map_err(|error| AcpWorkflowPlanError(error.to_string()))
    }

    pub(crate) async fn workflow_graph_json(&self) -> Result<Value, AcpWorkflowPlanError> {
        let machine = self.workflow_machine()?;
        serde_json::to_value(machine.graph_snapshot())
            .map_err(|error| AcpWorkflowPlanError(error.to_string()))
    }

    pub(crate) async fn workflow_history_json(&self) -> Result<Value, AcpWorkflowPlanError> {
        let machine = self.workflow_machine()?;
        serde_json::to_value(machine.history_snapshot())
            .map_err(|error| AcpWorkflowPlanError(error.to_string()))
    }

    pub(crate) async fn workflow_transition(
        &self,
        input: TransitionInput,
        identity: WorkflowOperation,
        argument_hash: String,
    ) -> Result<Value, AcpWorkflowPlanError> {
        let modes = self.thread_modes.snapshot();
        self.commit_record(move |guard| {
            ensure!(
                guard.active_interaction().is_none(),
                "Wait for the active ACP interaction before advancing the workflow"
            );
            let workflow = guard
                .workflow
                .as_ref()
                .ok_or_else(|| AcpWorkflowPlanError("ACP agent has no active workflow".into()))?;
            let registered = workflow
                .saved_mode
                .registered()
                .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
            let binding = registered.workflow_binding().ok_or_else(|| {
                AcpWorkflowPlanError("Selected Mode has no workflow graph".into())
            })?;
            let mut machine = WorkflowMachine::new(binding, workflow.state.clone());
            let response = machine
                .apply_transition(
                    input,
                    &identity,
                    argument_hash,
                    crate::studio::unix_seconds(),
                )
                .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
            let next = machine.into_state();
            let value = serde_json::to_value(&response)
                .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
            if next == workflow.state {
                return Ok(PreparedRecord::Ready(value));
            }
            let mut updated = workflow.clone();
            updated.state = next;
            write_workflow(&guard.plan, updated, &modes, true, value)
        })
        .await
        .map_err(|err| AcpWorkflowPlanError(err.to_string()))
    }

    pub(crate) async fn workflow_restart(
        &self,
        input: RestartInput,
        identity: WorkflowOperation,
        argument_hash: String,
    ) -> Result<Value, AcpWorkflowPlanError> {
        let modes = self.thread_modes.snapshot();
        self.commit_record(move |guard| {
            ensure!(
                guard.active_interaction().is_none(),
                "Wait for the active ACP interaction before restarting the workflow"
            );
            let workflow = guard
                .workflow
                .as_ref()
                .ok_or_else(|| AcpWorkflowPlanError("ACP agent has no active workflow".into()))?;
            let registered = workflow
                .saved_mode
                .registered()
                .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
            let binding = registered.workflow_binding().ok_or_else(|| {
                AcpWorkflowPlanError("Selected Mode has no workflow graph".into())
            })?;
            let mut machine = WorkflowMachine::new(binding, workflow.state.clone());
            let response = machine
                .apply_restart(
                    input,
                    &identity,
                    argument_hash,
                    crate::studio::unix_seconds(),
                )
                .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
            let next = machine.into_state();
            let value = serde_json::to_value(&response)
                .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
            if next == workflow.state {
                return Ok(PreparedRecord::Ready(value));
            }
            let mut updated = workflow.clone();
            updated.state = next;
            write_workflow(&guard.plan, updated, &modes, true, value)
        })
        .await
        .map_err(|err| AcpWorkflowPlanError(err.to_string()))
    }

    fn workflow_machine(&self) -> Result<WorkflowMachine, AcpWorkflowPlanError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let wf = guard
            .workflow
            .as_ref()
            .ok_or_else(|| AcpWorkflowPlanError("ACP agent has no active workflow".into()))?;
        let registered = wf
            .saved_mode
            .registered()
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        let binding = registered
            .workflow_binding()
            .ok_or_else(|| AcpWorkflowPlanError("Selected Mode has no workflow graph".into()))?;
        Ok(WorkflowMachine::new(binding, wf.state.clone()))
    }

    async fn persist_workflow(&self) -> Result<()> {
        let _gate = self.persist_gate.lock().await;
        let payload = {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(wf) = &guard.workflow else {
                return Ok(());
            };
            serde_json::to_vec_pretty(wf)?
        };
        write_bytes(self.resources_dir.join(WORKFLOW_FILE_NAME), payload).await
    }

    /// Fence late commands and confirm any earlier replacement before retiring the owner.
    pub(in crate::studio::runtime) async fn close_persistence(&self) -> Result<()> {
        self.persistence_closed.cancel();
        let modes = self.thread_modes.snapshot();
        self.commit_record_with(true, move |guard| {
            interaction::prepare_wake_rearm(guard, &modes)
        })
        .await
    }

    /// Confirms the original replacement, if one is awaiting confirmation.
    /// Call after subscribing to interaction changes so a later failed write is observable.
    pub(in crate::studio::runtime) async fn repair_persistence(&self) -> Result<()> {
        let unconfirmed = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unconfirmed_write
            .is_some();
        if unconfirmed {
            self.commit_record(|_| Ok(PreparedRecord::Ready(())))
                .await?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::studio::runtime) fn fail_next_install_confirmation(&self) {
        self.fail_after_install
            .store(true, std::sync::atomic::Ordering::Release);
    }

    #[cfg(test)]
    pub(in crate::studio::runtime) fn set_persistence_confirmation_blocked_for_test(
        &self,
        blocked: bool,
    ) {
        self.block_install_confirmation
            .store(blocked, std::sync::atomic::Ordering::Release);
    }

    async fn commit_record<T, F>(&self, prepare: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut AcpWorkflowStateInner) -> Result<PreparedRecord<T>> + Send + 'static,
    {
        self.commit_record_with(false, prepare).await
    }

    /// The spawned owner keeps the gate until disk, memory and notifications agree.
    async fn commit_record_with<T, F>(&self, closing: bool, prepare: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut AcpWorkflowStateInner) -> Result<PreparedRecord<T>> + Send + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let gate = Arc::clone(&self.persist_gate);
        let closed = self.persistence_closed.clone();
        let inner = Arc::clone(&self.inner);
        let updates = self.updates.clone();
        let interaction_wakes = self.interaction_wakes.clone();
        let resources_dir = self.resources_dir.clone();
        #[cfg(test)]
        let fail_after_install = Arc::clone(&self.fail_after_install);
        #[cfg(test)]
        let block_install_confirmation = Arc::clone(&self.block_install_confirmation);
        tokio::spawn(async move {
            let outcome = async {
                let _gate = gate.lock().await;
                ensure!(
                    closing || !closed.is_cancelled(),
                    "ACP session state owner is closed"
                );
                let uncertain = inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .unconfirmed_write
                    .as_ref()
                    .map(|pending| {
                        (
                            resources_dir.join(pending.record.install.file_name()),
                            pending.record.bytes.clone(),
                            pending.previous.clone(),
                        )
                    });
                if let Some((path, bytes, previous)) = uncertain {
                    #[cfg(test)]
                    ensure!(
                        !block_install_confirmation.load(std::sync::atomic::Ordering::Acquire),
                        "injected failure while confirming ACP state replacement"
                    );
                    persistence::confirm(path, bytes, previous).await?;
                    let mut guard = inner
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let pending = guard
                        .unconfirmed_write
                        .take()
                        .expect("the persistence gate preserves the candidate");
                    pending
                        .record
                        .publish(&mut guard, &updates, &interaction_wakes);
                }
                let prepared = {
                    let mut guard = inner
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    prepare(&mut guard)?
                };
                let PreparedWrite { record, value } = match prepared {
                    PreparedRecord::Ready(value) => return Ok(value),
                    PreparedRecord::Write(write) => *write,
                };
                let path = resources_dir.join(record.install.file_name());
                #[cfg(test)]
                let fail_after_install =
                    fail_after_install.swap(false, std::sync::atomic::Ordering::AcqRel);
                #[cfg(not(test))]
                let fail_after_install = false;
                match persistence::install(path, record.bytes.clone(), fail_after_install).await? {
                    persistence::Attempt::Durable => {
                        let mut guard = inner
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        record.publish(&mut guard, &updates, &interaction_wakes);
                        Ok(value)
                    }
                    persistence::Attempt::Unconfirmed { previous, error } => {
                        inner
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .unconfirmed_write =
                            Some(Box::new(UnconfirmedWrite { record, previous }));
                        // A subscriber can now repair the candidate even when no tool or UI
                        // caller returns. This is not an admitted ACP reminder.
                        interaction_wakes.send_modify(|version| *version += 1);
                        Err(error)
                    }
                }
            }
            .await;
            let _ = tx.send(outcome);
        });
        rx.await
            .context("ACP persist task ended before reporting a result")?
    }
}

impl PlanHost for AcpWorkflowPlanOwner {
    type Context = AcpPlanToolContext;
    type Error = AcpWorkflowPlanError;

    async fn current(&self, _context: Self::Context) -> Result<PlanSnapshot, Self::Error> {
        self.repair_persistence()
            .await
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .ensure_confirmed()
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        let plan = Plan::from_record(guard.plan.clone())
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        Ok(plan.snapshot())
    }

    async fn next(&self, _context: Self::Context) -> Result<PlanNextResponse, Self::Error> {
        self.repair_persistence()
            .await
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .ensure_confirmed()
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        let plan = Plan::from_record(guard.plan.clone())
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        Ok(plan.next())
    }

    async fn history(
        &self,
        args: PlanHistoryArgs,
        _context: Self::Context,
    ) -> Result<PlanHistoryResponse, Self::Error> {
        self.repair_persistence()
            .await
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .ensure_confirmed()
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        let plan = Plan::from_record(guard.plan.clone())
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        Ok(plan.history(args.limit))
    }

    async fn transition(
        &self,
        args: PlanTransitionArgs,
        context: Self::Context,
    ) -> Result<PlanTransitionOutcome, Self::Error> {
        let origin = self
            .capture_interaction_run()
            .await
            .map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
        self.transition_agent_plan_for_run(args, context, origin, CancellationToken::new())
            .await
    }
}

impl AcpWorkflowPlanOwner {
    async fn transition_agent_plan_for_run(
        &self,
        args: PlanTransitionArgs,
        context: AcpPlanToolContext,
        origin: AcpInteractionRun,
        caller: CancellationToken,
    ) -> Result<PlanTransitionOutcome, AcpWorkflowPlanError> {
        self.transition_agent_plan(args, context, move || {
            ensure!(!caller.is_cancelled(), "ACP Plan call cancelled");
            origin.ensure_live()
        })
        .await
    }

    /// Prepare Plan state in a fixture that deliberately has no active SDK prompt.
    #[cfg(test)]
    pub(super) async fn transition_plan_fixture(
        &self,
        args: PlanTransitionArgs,
        context: AcpPlanToolContext,
    ) -> Result<PlanTransitionOutcome, AcpWorkflowPlanError> {
        self.transition_agent_plan(args, context, || Ok(())).await
    }

    async fn transition_agent_plan(
        &self,
        args: PlanTransitionArgs,
        context: AcpPlanToolContext,
        authorize_write: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<PlanTransitionOutcome, AcpWorkflowPlanError> {
        let identity = format!("{}/{}/{}", self.thread_id, context.turn_id, context.call_id);
        let modes = self.thread_modes.snapshot();
        self.commit_record(move |guard| {
            let active = guard.active_interaction();
            let withdrawing = active.is_some_and(|pending| {
                pending.plan_version.is_some() && args.target_state == PlanState::Drafting
            });
            ensure!(
                active.is_none() || withdrawing,
                "Wait for the active ACP interaction before changing the Plan"
            );
            let (plan, outcome) = apply_plan_transition(
                &guard.plan,
                args,
                identity,
                PlanActor::Agent,
                context.now_ms,
            )?;
            if !outcome.accepted || outcome.replayed {
                return Ok(PreparedRecord::Ready(outcome));
            }
            authorize_write()?;
            let mut interactions = guard.interactions.clone();
            if withdrawing && let Some(pending) = interactions.last_mut() {
                pending.withdraw(outcome.snapshot.revision);
            }
            write_plan(
                guard.workflow.as_ref(),
                plan,
                interactions,
                &modes,
                PlanPublication::Snapshot,
                outcome,
            )
        })
        .await
        .map_err(|err| AcpWorkflowPlanError(err.to_string()))
    }
}

fn apply_plan_transition(
    record: &PlanRecord,
    args: PlanTransitionArgs,
    identity: String,
    actor: PlanActor,
    now_ms: i64,
) -> Result<(PlanRecord, PlanTransitionOutcome)> {
    let mut plan =
        Plan::from_record(record.clone()).map_err(|err| AcpWorkflowPlanError(err.to_string()))?;
    let mut command = PlanTransitionCommand::from_args(args, actor, now_ms);
    command.idempotency_key.get_or_insert(identity);
    let outcome = plan.transition(command);
    Ok((plan.into_record(), outcome))
}

enum PlanPublication {
    Quiet,
    Snapshot,
}

enum PreparedRecord<T> {
    Ready(T),
    Write(Box<PreparedWrite<T>>),
}

struct PreparedWrite<T> {
    record: PreparedInstall,
    value: T,
}

struct UnconfirmedWrite {
    record: PreparedInstall,
    previous: persistence::FileBytes,
}

struct PreparedInstall {
    bytes: Arc<[u8]>,
    install: InstalledRecord,
    snapshot: Option<AcpWorkflowStateSnapshot>,
}

impl PreparedInstall {
    fn publish(
        self,
        guard: &mut AcpWorkflowStateInner,
        updates: &watch::Sender<Option<AcpWorkflowStateSnapshot>>,
        wakes: &watch::Sender<u64>,
    ) {
        let was_pending = guard.active_interaction().is_some();
        self.install.commit(guard);
        if let Some(mut snapshot) = self.snapshot {
            snapshot.pending_interaction = guard.pending_interaction();
            updates.send_replace(Some(snapshot));
        }
        if was_pending && guard.active_interaction().is_none() {
            wakes.send_modify(|version| *version += 1);
        }
    }
}

enum InstalledRecord {
    Workflow(Box<PersistedAcpWorkflow>),
    Plan(Box<interaction::PersistedAcpPlan>),
}

impl InstalledRecord {
    fn file_name(&self) -> &'static str {
        match self {
            Self::Workflow(_) => WORKFLOW_FILE_NAME,
            Self::Plan(_) => PLAN_FILE_NAME,
        }
    }

    fn commit(self, guard: &mut AcpWorkflowStateInner) {
        match self {
            Self::Workflow(workflow) => guard.workflow = Some(*workflow),
            Self::Plan(state) => {
                guard.plan = state.plan;
                guard.interactions = state.interactions;
            }
        }
    }
}

fn write_workflow<T>(
    current_plan: &PlanRecord,
    workflow: PersistedAcpWorkflow,
    modes: &crate::mode::ThreadModeRegistrySnapshot,
    notify: bool,
    value: T,
) -> Result<PreparedRecord<T>> {
    let bytes = serde_json::to_vec_pretty(&workflow)?;
    let snapshot = notify.then(|| {
        AcpWorkflowPlanOwner::snapshot_locked(
            &AcpWorkflowStateInner {
                workflow: Some(workflow.clone()),
                plan: current_plan.clone(),
                interactions: Vec::new(),
                wake_claim: None,
                unconfirmed_write: None,
            },
            modes,
        )
    });
    Ok(PreparedRecord::Write(Box::new(PreparedWrite {
        record: PreparedInstall {
            bytes: bytes.into(),
            install: InstalledRecord::Workflow(Box::new(workflow)),
            snapshot,
        },
        value,
    })))
}

fn write_plan<T>(
    current_workflow: Option<&PersistedAcpWorkflow>,
    plan: PlanRecord,
    interactions: Vec<InteractionRecord>,
    modes: &crate::mode::ThreadModeRegistrySnapshot,
    publication: PlanPublication,
    value: T,
) -> Result<PreparedRecord<T>> {
    let snapshot = (!matches!(publication, PlanPublication::Quiet)).then(|| {
        AcpWorkflowPlanOwner::snapshot_locked(
            &AcpWorkflowStateInner {
                workflow: current_workflow.cloned(),
                plan: plan.clone(),
                interactions: Vec::new(),
                wake_claim: None,
                unconfirmed_write: None,
            },
            modes,
        )
    });
    let state = interaction::PersistedAcpPlan { plan, interactions };
    let bytes = serde_json::to_vec_pretty(&state)?;
    Ok(PreparedRecord::Write(Box::new(PreparedWrite {
        record: PreparedInstall {
            bytes: bytes.into(),
            install: InstalledRecord::Plan(Box::new(state)),
            snapshot,
        },
        value,
    })))
}

fn studio_host_state_block(workflow: &PersistedAcpWorkflow, plan: &PlanSnapshot) -> String {
    let mode = &workflow.saved_mode.definition;
    let machine_json = workflow.state.current_run.as_ref().map(|run| {
        let graph = workflow.saved_mode.definition.workflow.as_ref();
        let current_state =
            graph.and_then(|g| g.states.iter().find(|s| s.id == run.current_state_id));
        let outgoing: Vec<Value> = graph
            .map(|g| {
                g.transitions
                    .iter()
                    .filter(|t| t.source_state_id == run.current_state_id)
                    .map(|t| {
                        serde_json::json!({
                            "targetStateId": t.target_state_id,
                            "guard": t.guard,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        serde_json::json!({
            "modeId": workflow.mode_id,
            "modeDisplayName": workflow.saved_mode.definition.display_name,
            "runId": run.run_id,
            "revision": workflow.state.revision,
            "lifecycle": run.lifecycle,
            "currentState": current_state,
            "allowedTransitions": outgoing,
        })
    });
    let plan_json = serde_json::json!({
        "state": plan.state,
        "revision": plan.revision,
        "hasDocument": plan.document.is_some(),
    });
    format!(
        "[Studio Host State]\nMode `{}` (`{}`) instructions:\n{}\n\
         Use the current Mode and workflow snapshot below. Use the `anywork_` prefix \
         for Mode tools, including `anywork_workflow_transition` and `anywork_plan_transition`.\n\
         {}\nPlan: {}\nUse `anywork_plan_current` to read the full Plan.\n",
        mode.display_name,
        workflow.mode_id,
        mode.prompt.trim(),
        machine_json.as_ref().map_or_else(
            || "Workflow: none".to_string(),
            |value| format!("Workflow: {value}")
        ),
        plan_json,
    )
}

async fn write_bytes(path: PathBuf, bytes: Vec<u8>) -> Result<()> {
    let display = path.display().to_string();
    tokio::task::spawn_blocking(move || pl_tool::workspace::write_file_atomically(&path, &bytes))
        .await
        .with_context(|| format!("join ACP state persist `{display}`"))?
        .with_context(|| format!("persist ACP state `{display}`"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use anyhow::Context;
    use pl_tool_plan::{PlanState, PlanTransitionArgs};
    use tokio::time::timeout;

    use super::{
        AcpPlanToolContext, AcpWorkflowPlanOwner, PLAN_FILE_NAME, PersistedAcpWorkflow,
        WORKFLOW_FILE_NAME,
    };
    use crate::mode::ThreadModeManager;
    use crate::studio::thread::register_builtins;
    use crate::workflow_tool::machine::{CompletionInput, TransitionInput, WorkflowOperation};

    async fn started_owner(dir: &Path) -> anyhow::Result<Arc<AcpWorkflowPlanOwner>> {
        let modes = ThreadModeManager::default();
        register_builtins(&modes)?;
        let owner = AcpWorkflowPlanOwner::load_or_init(
            "thread-persist".into(),
            true,
            dir.to_path_buf(),
            modes,
            None,
        )
        .await?;
        owner.reconcile_run_for_turn().await?;
        Ok(owner)
    }

    fn workflow_on_disk(dir: &Path) -> PersistedAcpWorkflow {
        let bytes = std::fs::read(dir.join(WORKFLOW_FILE_NAME)).expect("workflow file");
        serde_json::from_slice(&bytes).expect("workflow json")
    }

    fn state_id(workflow: &PersistedAcpWorkflow) -> String {
        workflow
            .state
            .current_run
            .as_ref()
            .expect("active run")
            .current_state_id
            .clone()
    }

    fn force_to_planning(owner_dir: &Path) -> TransitionInput {
        let workflow = workflow_on_disk(owner_dir);
        let run = workflow.state.current_run.expect("active run");
        TransitionInput {
            expected_run_id: run.run_id,
            expected_revision: workflow.state.revision,
            expected_state_id: run.current_state_id,
            target_state_id: "planning".into(),
            force: true,
            completion: CompletionInput {
                reason: "force".into(),
                summary: "move".into(),
                evidence: vec!["e".into()],
            },
        }
    }

    fn operation(call_id: &str) -> WorkflowOperation {
        WorkflowOperation {
            turn_id: "turn-1".into(),
            call_id: call_id.into(),
        }
    }

    fn plan_args(force: bool) -> PlanTransitionArgs {
        PlanTransitionArgs {
            target_state: if force {
                PlanState::Drafting
            } else {
                PlanState::Approved
            },
            content: Some("# Plan\n\n- step".into()),
            feedback: None,
            reason: Some("commit".into()),
            force,
            expected_revision: Some(0),
            idempotency_key: None,
        }
    }

    fn plan_context(call_id: &str) -> AcpPlanToolContext {
        AcpPlanToolContext {
            call_id: call_id.into(),
            turn_id: "turn-1".into(),
            now_ms: 1_700_000_000_000,
        }
    }

    #[tokio::test]
    async fn unchanged_workflow_and_plan_do_not_persist_or_notify() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = started_owner(dir.path()).await?;
        let mut updates = owner.subscribe();
        updates.borrow_and_update();
        let before = std::fs::read(dir.path().join(WORKFLOW_FILE_NAME))?;

        let again = owner
            .reconcile_run_for_turn()
            .await?
            .context("root host state")?;
        assert!(again.content.contains(crate::studio::thread::PROMPT));
        assert!(again.content.contains("anywork_workflow_transition"));
        assert!(!updates.has_changed().expect("workflow watch"));
        assert_eq!(std::fs::read(dir.path().join(WORKFLOW_FILE_NAME))?, before);

        let current = owner.workflow_current_json().await?;
        let rejected = owner
            .workflow_transition(
                TransitionInput {
                    expected_run_id: current["runId"].as_str().unwrap().to_string(),
                    expected_revision: current["revision"].as_u64().unwrap() + 1,
                    expected_state_id: current["currentStateId"].as_str().unwrap().to_string(),
                    target_state_id: "planning".into(),
                    force: true,
                    completion: CompletionInput {
                        reason: "stale".into(),
                        summary: "stale".into(),
                        evidence: Vec::new(),
                    },
                },
                operation("reject-workflow"),
                "hash-reject".into(),
            )
            .await?;
        assert_eq!(rejected["accepted"], false);
        assert!(!updates.has_changed().expect("workflow watch"));
        assert_eq!(std::fs::read(dir.path().join(WORKFLOW_FILE_NAME))?, before);

        let rejected_plan = owner
            .transition_plan_fixture(plan_args(false), plan_context("reject-plan"))
            .await?;
        assert!(!rejected_plan.accepted);
        assert_eq!(owner.snapshot().plan.expect("plan").revision, 0);
        assert!(!dir.path().join(PLAN_FILE_NAME).exists());
        assert!(!updates.has_changed().expect("workflow watch"));
        Ok(())
    }

    #[tokio::test]
    async fn blocked_state_path_does_not_advance_memory_or_notification() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let resources = dir.path().join("resources");
        let saved = dir.path().join("saved");
        let owner = started_owner(&resources).await?;
        let before = std::fs::read(resources.join(WORKFLOW_FILE_NAME))?;
        let before_state = state_id(&workflow_on_disk(&resources));
        let transition = force_to_planning(&resources);
        let mut updates = owner.subscribe();
        updates.borrow_and_update();
        // Preserve the original files while making future writes fail on every platform.
        std::fs::rename(&resources, &saved)?;
        std::fs::write(&resources, b"block the state directory")?;

        let workflow_error = owner
            .workflow_transition(
                transition,
                operation("blocked-workflow"),
                "hash-blocked-workflow".into(),
            )
            .await
            .expect_err("workflow persist must fail");
        assert!(
            workflow_error.to_string().contains("persist ACP state"),
            "{workflow_error}"
        );
        let plan_error = owner
            .transition_plan_fixture(plan_args(true), plan_context("blocked-plan"))
            .await
            .expect_err("plan persist must fail");
        assert!(
            plan_error.to_string().contains("persist ACP state"),
            "{plan_error}"
        );

        assert_eq!(std::fs::read(saved.join(WORKFLOW_FILE_NAME))?, before);
        assert_eq!(
            owner.snapshot().run.expect("run").current_state_id,
            before_state
        );
        assert_eq!(owner.snapshot().plan.expect("plan").revision, 0);
        assert!(!saved.join(PLAN_FILE_NAME).exists());
        assert_eq!(std::fs::read(&resources)?, b"block the state directory");
        assert!(!updates.has_changed().expect("workflow watch"));
        Ok(())
    }

    #[tokio::test]
    async fn caller_cancel_still_commits_persisted_workflow() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = started_owner(dir.path()).await?;
        let before = std::fs::read(dir.path().join(WORKFLOW_FILE_NAME))?;
        let before_state = state_id(&workflow_on_disk(dir.path()));
        let mut updates = owner.subscribe();
        updates.borrow_and_update();
        // Hold the same gate that serializes ordinary writes. Polling the call once
        // schedules the commit and leaves the caller waiting for its receipt.
        let gate = owner.persist_gate.lock().await;
        {
            let mut caller = std::pin::pin!(owner.workflow_transition(
                force_to_planning(dir.path()),
                operation("cancel-workflow"),
                "hash-cancel".into(),
            ));
            assert!(futures::poll!(caller.as_mut()).is_pending());
        }
        assert_eq!(state_id(&workflow_on_disk(dir.path())), before_state);
        assert_eq!(std::fs::read(dir.path().join(WORKFLOW_FILE_NAME))?, before);
        assert_eq!(
            owner.snapshot().run.expect("run").current_state_id,
            before_state
        );
        assert!(!updates.has_changed().expect("workflow watch"));

        drop(gate);
        timeout(Duration::from_secs(5), updates.changed())
            .await
            .expect("background commit should notify")?;
        assert_eq!(
            owner.snapshot().run.expect("run").current_state_id,
            "planning"
        );
        assert_eq!(state_id(&workflow_on_disk(dir.path())), "planning");
        assert_ne!(std::fs::read(dir.path().join(WORKFLOW_FILE_NAME))?, before);
        Ok(())
    }
}
