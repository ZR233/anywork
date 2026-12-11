//! Managed final child close: permanent execution seal, real joins/save ACKs, one owned worktree.

use super::{
    CloseStorage, EntryPurpose, SessionRuntime, ThreadAssemblyError,
    agent_evaluation::EvaluationAdmission, owner::StudioSessionOwner,
};
use crate::session::NativeHostExt;
use crate::studio::{agent_close::state_error, thread_factory::PreparedChildClose};
use any_agent::{
    Agent,
    thread::{AgentHost, ThreadLifecycle, current::ThreadCurrent},
};
use anyhow::{Context, Result, ensure};
use pl_tool::collaboration::control::{AgentCloseOutcome, AgentCloseResult, AgentWorktreeCleanup};
use pl_tool::collaboration::thread::{AgentCloseOptions, CloseEvaluation, WorkspaceRelease};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(super) enum CloseMember {
    Native(Box<crate::Thread>),
    Acp(String),
}

impl CloseMember {
    pub(super) fn id(&self) -> &str {
        match self {
            Self::Native(record) => &record.id,
            Self::Acp(id) => id,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("child {id} cannot close: {source:#}")]
struct CloseAdmissionError {
    id: String,
    #[source]
    source: anyhow::Error,
}

impl StudioSessionOwner {
    pub(crate) async fn close_child_tree(
        &self,
        owner: SessionRuntime,
        caller: String,
        target: String,
        options: AgentCloseOptions,
        root_operation: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<AgentCloseOutcome> {
        owner.ensure_agent_admission_open(&caller)?;
        ensure!(caller != target, "close target must be a strict descendant");
        self.authorize(&caller, &target).await?;
        let root = self.identity(&caller)?;
        let target_identity = self.identity(&target)?;
        ensure!(
            root.parent_agent_id.is_none(),
            "close caller must be an active root"
        );
        let evaluation = match options.evaluation {
            CloseEvaluation::Record(evaluation) => {
                evaluation.validate()?;
                ensure!(
                    self.direct_child(&caller, &target)?,
                    "only direct Native children can be evaluated; set skipEvaluation to close this descendant"
                );
                Some(crate::EvaluateAgentRequest {
                    target: target.clone(),
                    evaluation,
                })
            }
            CloseEvaluation::Skip => None,
        };
        let targets = self
            .child_close_scope(&caller, &target_identity.agent_id)
            .await?;
        let target_backend = targets
            .iter()
            .find(|(_, id, _)| id == &target)
            .map(|(_, _, backend)| backend)
            .context("target is missing from its collaboration tree")?;
        ensure!(
            *target_backend != crate::AgentBackendKind::Acp || evaluation.is_none(),
            "ACP children do not have a frozen Native model for evaluation; set skipEvaluation to close"
        );
        let scope = targets
            .iter()
            .map(|(depth, id, _)| (*depth, id.clone()))
            .collect::<Vec<_>>();
        let _seals = owner
            .seal_agent_close(&scope, WorkspaceRelease::Preserve)
            .await?;
        // A descendant could have published while the root was collecting/draining the scope.
        ensure!(
            targets
                == self
                    .child_close_scope(&caller, &target_identity.agent_id)
                    .await?,
            "child close scope changed during admission; retry"
        );
        let backends = targets
            .iter()
            .map(|(_, id, backend)| (id.clone(), *backend))
            .collect::<BTreeMap<_, _>>();
        let closing = backends.keys().cloned().collect::<BTreeSet<_>>();
        let mut prepared = Vec::with_capacity(targets.len());
        let mut acp_publications = BTreeMap::new();
        for (_, id, backend) in targets {
            let (member, mut candidate) = self.prepare_close_member(&owner, id, backend).await?;
            // Force changes only the content check. Admission still fences execution,
            // borrowers and ACP publications before any permanent close effects.
            if candidate.has_new_worktree() {
                candidate
                    .admit(&self.factory, &closing, options.force, |id| {
                        let backend = *backends
                            .get(id)
                            .context("worktree borrower is outside the close scope")?;
                        let resources = if backend == crate::AgentBackendKind::Acp {
                            owner.resident_acp(id)?
                        } else {
                            None
                        };
                        // Composer can drop the member permit while a replacement is pending.
                        if let Some(resources) = &resources
                            && !acp_publications.contains_key(id)
                        {
                            let publication =
                                resources.try_hold_prompt_publication().with_context(|| {
                                    format!("wait for pending ACP input publication for {id}")
                                })?;
                            acp_publications.insert(id.to_owned(), publication);
                        }
                        Self::ensure_close_worktree_idle(&owner, id, backend, resources.as_deref())
                            .with_context(|| {
                                format!("workspace execution owner {id} is not settled")
                            })
                    })
                    .await
                    .map_err(|source| CloseAdmissionError {
                        id: member.id().into(),
                        source,
                    })?;
            }
            prepared.push((member, candidate));
        }
        let evaluation = match evaluation {
            Some(request) => {
                let receipt = if self.store.agent_close(&target).await?.is_some() {
                    self.store.evaluations().replay(&caller, &request).await?
                } else {
                    self.evaluate_final(&owner, &caller, request, EvaluationAdmission::Closing)
                        .await?
                };
                Some(receipt)
            }
            None => None,
        };
        let mut failures = Vec::new();
        let mut facts = BTreeMap::new();
        let mut ordered = Vec::with_capacity(prepared.len());
        for (member, candidate) in prepared {
            let id = member.id();
            let mut fact = AgentCloseResult {
                agent_id: self.identity(id)?.agent_id.to_string(),
                execution_closed: false,
                worktree_cleanup: AgentWorktreeCleanup::Pending,
            };
            match candidate.persist(&self.factory, options.force).await {
                Ok(record) => {
                    fact.execution_closed = record.execution_closed;
                    fact.worktree_cleanup = record.worktree_cleanup;
                }
                Err(error) => {
                    if let Err(save) = self.factory.record_child_close_error(id, &error).await {
                        failures.push(format!("{id}: close error save failed: {save:#}"));
                    }
                    failures.push(format!("{id}: {error:#}"));
                }
            }
            facts.insert(id.to_owned(), fact);
            ordered.push(member);
        }
        // ACP result delivery may need the Native parent's inbox gate. Admission remains sealed.
        drop(root_operation);
        drop(acp_publications);
        failures.extend(self.join_closed_children(&owner, &ordered).await);
        for (_, id) in &scope {
            match self.store.agent_close(id).await {
                Ok(Some(record)) => {
                    if let Some(fact) = facts.get_mut(id) {
                        fact.execution_closed |= record.execution_closed;
                        if matches!(fact.worktree_cleanup, AgentWorktreeCleanup::Pending)
                            || (!fact.worktree_cleanup.is_terminal()
                                && record.worktree_cleanup.is_terminal())
                        {
                            fact.worktree_cleanup = record.worktree_cleanup;
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => failures.push(format!("{id}: close result read failed: {error:#}")),
            }
        }
        if failures.is_empty()
            && facts
                .values()
                .any(|fact| !fact.execution_closed || !fact.worktree_cleanup.is_terminal())
        {
            failures.push("child close has unfinished execution or worktree cleanup".into());
        }
        Ok(AgentCloseOutcome {
            target: target_identity.agent_id.to_string(),
            agents: scope
                .iter()
                .filter_map(|(_, id)| facts.remove(id))
                .collect(),
            evaluation,
            error: (!failures.is_empty())
                .then(|| state_error(&anyhow::anyhow!("{}", failures.join("; ")))),
        })
    }

    async fn child_close_scope(
        &self,
        caller: &str,
        target: &crate::AgentId,
    ) -> Result<Vec<(usize, String, crate::AgentBackendKind)>> {
        let mut scope = Vec::new();
        for (member, _) in self.factory.directory_rows_for_root(caller).await? {
            if member.thread_id != caller {
                let path = self.authorize(caller, &member.thread_id).await?;
                if path.contains(target) {
                    let backend = match member.backend {
                        crate::AgentBackend::Native { .. } => crate::AgentBackendKind::Native,
                        crate::AgentBackend::Acp { .. } => crate::AgentBackendKind::Acp,
                    };
                    scope.push((path.len(), member.thread_id, backend));
                }
            }
        }
        scope.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
        Ok(scope)
    }

    async fn prepare_close_member(
        &self,
        owner: &SessionRuntime,
        id: String,
        backend: crate::AgentBackendKind,
    ) -> Result<(CloseMember, PreparedChildClose)> {
        match backend {
            crate::AgentBackendKind::Native => {
                let record = self.record(&id).await?;
                let snapshot = if self.store.agent_close(&id).await?.is_some() {
                    None
                } else if let Some(thread) = owner.observed_thread(&id) {
                    Some(thread.snapshot())
                } else {
                    let current =
                        crate::studio::thread_factory::recovery::load_current_for_recovery(
                            &self.store,
                            &record,
                        )
                        .await?
                        .context("saved child has no canonical current")?;
                    Some(current.state.to_paused_snapshot())
                };
                let candidate = self
                    .factory
                    .prepare_native_child_close(&record, snapshot.as_ref())
                    .await?;
                Ok((CloseMember::Native(Box::new(record)), candidate))
            }
            crate::AgentBackendKind::Acp => {
                let candidate = self.factory.prepare_acp_child_close(&id).await?;
                Ok((CloseMember::Acp(id), candidate))
            }
        }
    }

    fn ensure_close_worktree_idle(
        owner: &SessionRuntime,
        id: &str,
        backend: crate::AgentBackendKind,
        resources: Option<&crate::studio::runtime::acp_business::AcpResources>,
    ) -> Result<()> {
        let state = owner.0.state();
        ensure!(
            !(state.session.is_held(id) || state.session.activation.is_failed(id)),
            "child worktree preparation is still settling; wait before closing"
        );
        drop(state);
        match backend {
            crate::AgentBackendKind::Native => {
                if let Some(thread) = owner.observed_thread(id) {
                    let snapshot = thread.snapshot();
                    super::agent_evaluation::validate_idle(&snapshot).context(
                        "wait for or interrupt child execution before closing its worktree",
                    )?;
                    ensure!(
                        snapshot.tool_cleanup.pending == 0
                            && snapshot.tool_cleanup.failures.is_empty()
                            && !snapshot.execution_followup_pending,
                        "child worktree execution is still settling; wait before closing"
                    );
                }
            }
            crate::AgentBackendKind::Acp => {
                if let Some(resources) = resources {
                    resources.ensure_worktree_close_idle()?;
                }
            }
        }
        Ok(())
    }

    /// Shared close progress for explicit and recovered intents. Every resident owner is
    /// interrupted first, each saved child's owners are then joined through `close_saved_child`,
    /// and only a child whose durable intent is execution-closed proceeds to owned-worktree
    /// removal. Returns per-child diagnostics; the caller owns admission, sealing and outcome.
    pub(super) async fn join_closed_children(
        &self,
        owner: &SessionRuntime,
        targets: &[CloseMember],
    ) -> Vec<String> {
        let mut failures = Vec::new();
        let mut closing = Vec::with_capacity(targets.len());
        for member in targets {
            let id = member.id();
            match self.store.agent_close(id).await {
                Ok(Some(_)) => {
                    if let CloseMember::Native(_) = member
                        && let Some(thread) = owner.observed_thread(id)
                    {
                        thread.interrupt();
                    }
                    closing.push(member);
                }
                Ok(None) => {}
                Err(error) => failures.push(format!("{id}: close intent read failed: {error:#}")),
            }
        }
        for member in closing {
            let id = member.id();
            let result = match member {
                CloseMember::Native(record) => self.close_saved_child(owner, record).await,
                CloseMember::Acp(id) => {
                    let operation = owner.agent_operation(id).await;
                    let result = owner
                        .close_with_permit(id, operation)
                        .await
                        .map_err(anyhow::Error::new);
                    owner.release_all_child_wake_leases(id);
                    match result {
                        Ok(()) => self.factory.finish_acp_child_execution(id).await,
                        Err(error) => Err(error),
                    }
                }
            };
            if let Err(error) = result {
                if let Err(save) = self.factory.record_child_close_error(id, &error).await {
                    failures.push(format!("{id}: close error save failed: {save:#}"));
                }
                failures.push(format!("{id}: {error:#}"));
            }
        }
        // All selected real borrowers are joined before any selected worktree may be removed.
        for member in targets {
            let id = member.id();
            match self.store.agent_close(id).await {
                Ok(Some(intent)) if intent.execution_closed => {}
                Ok(_) => continue,
                Err(error) => {
                    failures.push(format!("{id}: close intent read failed: {error:#}"));
                    continue;
                }
            }
            let result = match member {
                CloseMember::Native(record) => {
                    self.factory.finish_child_worktree_cleanup(record).await
                }
                CloseMember::Acp(id) => self.factory.finish_acp_child_close(id).await,
            };
            match result {
                Ok((_, Some(error))) => failures.push(format!("{id}: {}", error.message)),
                Err(error) => failures.push(format!("{id}: {error:#}")),
                Ok((_, None)) => {}
            }
        }
        failures
    }
}

enum ChildClosePhase {
    AlreadyExecutionClosed,
    ResidentOpen(AgentHost),
    ResidentClosing(AgentHost),
    ResidentClosedWithMarker(AgentHost),
    ResidentClosedWithoutMarker(AgentHost),
    ColdRecovery,
}

impl StudioSessionOwner {
    async fn recover_cold_child_close(
        &self,
        owner: &SessionRuntime,
        record: &crate::Thread,
        operation: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<()> {
        let current =
            crate::studio::thread_factory::recovery::load_current_for_recovery(&self.store, record)
                .await?
                .context("cold child has no saved current proving its shutdown state")?;
        let state = current.state.to_paused_snapshot();
        self.factory.validate_child_close(record, &state)?;
        // The paused Core view deliberately reopens lifecycle; the saved Current itself
        // carries the original producer's completed resource-close observation.
        if current.state.lifecycle == ThreadLifecycle::Closed
            && crate::studio::agent_close::is_explicitly_closed(&state)?
            && owner.observed_thread(&record.id).is_none()
        {
            self.factory.project_child_close(record, &state).await?;
            owner.acknowledge_parent_reports(record).await?;
            return self.factory.finish_child_execution(record).await;
        }
        self.install_storage_owner(owner, record, current, EntryPurpose::CloseStorage)?;
        owner.attach_close_storage(&record.id).await?;
        let thread = owner
            .observed_thread(&record.id)
            .context("closing child owner is missing")?;
        crate::studio::agent_close::commit(&thread).await?;
        owner.freeze_agent_close_disposition(&record.id, WorkspaceRelease::Preserve)?;
        let projection = self
            .factory
            .project_child_close(record, &thread.snapshot())
            .await;
        owner.close_with_permit(&record.id, operation).await?;
        owner.acknowledge_parent_reports(record).await?;
        projection?;
        self.factory.finish_child_execution(record).await
    }

    pub(crate) async fn close_saved_child(
        &self,
        owner: &SessionRuntime,
        record: &crate::Thread,
    ) -> Result<()> {
        let intent = self
            .store
            .agent_close(&record.id)
            .await?
            .context("child has no close intent")?;
        let closing = owner
            .0
            .state()
            .session
            .members
            .entries
            .get_mut(&record.id)
            .and_then(|entry| {
                let native = entry.native_mut().ok()?;
                Some({
                    native.ready = false;
                    native.thread.clone()
                })
            });
        if let Some(thread) = closing {
            drop(owner.prepare_close(&record.id, &thread));
        }
        owner.release_all_child_wake_leases(&record.id);
        let operation = owner.agent_operation(&record.id).await;
        let receiver = owner
            .0
            .state()
            .session
            .members
            .entries
            .get(&record.id)
            .and_then(|entry| {
                (entry.native().ok()?.purpose == EntryPurpose::ReportReceiver)
                    .then_some(entry.native().ok()?.incarnation.clone())
            });
        if let Some(incarnation) = receiver {
            // A parent selected for final close may itself retain a failed report receiver.
            // Settle that exact temporary core before replacing or closing its canonical owner.
            owner
                .release_report_receiver(&record.id, &incarnation)
                .await?;
        }
        let phase = if intent.execution_closed {
            ChildClosePhase::AlreadyExecutionClosed
        } else {
            match owner.observed_thread(&record.id) {
                None => ChildClosePhase::ColdRecovery,
                Some(thread) => {
                    let snapshot = thread.snapshot();
                    match snapshot.lifecycle {
                        ThreadLifecycle::Open => ChildClosePhase::ResidentOpen(thread),
                        ThreadLifecycle::Closing => ChildClosePhase::ResidentClosing(thread),
                        ThreadLifecycle::Closed => {
                            if crate::studio::agent_close::is_explicitly_closed(&snapshot)? {
                                ChildClosePhase::ResidentClosedWithMarker(thread)
                            } else {
                                ChildClosePhase::ResidentClosedWithoutMarker(thread)
                            }
                        }
                    }
                }
            }
        };
        match phase {
            ChildClosePhase::AlreadyExecutionClosed => Ok(()),
            ChildClosePhase::ColdRecovery => {
                Box::pin(self.recover_cold_child_close(owner, record, operation)).await
            }
            resident => {
                self.close_resident_saved_child(owner, record, operation, resident)
                    .await
            }
        }
    }

    // Keep resident attach/flush state off the cold recovery stack. Recovery may append a
    // pending report to History while holding the original close permit.
    fn close_resident_saved_child<'a>(
        &'a self,
        owner: &'a SessionRuntime,
        record: &'a crate::Thread,
        operation: tokio::sync::OwnedMutexGuard<()>,
        phase: ChildClosePhase,
    ) -> impl std::future::Future<Output = Result<()>> + Send + 'a {
        Box::pin(async move {
            match phase {
                ChildClosePhase::ResidentOpen(thread) => {
                    owner.attach_close_storage(&record.id).await?;
                    crate::studio::agent_close::commit(&thread).await?;
                    owner.freeze_agent_close_disposition(&record.id, WorkspaceRelease::Preserve)?;
                    let projection = self
                        .factory
                        .project_child_close(record, &thread.snapshot())
                        .await;
                    owner.close_with_permit(&record.id, operation).await?;
                    owner.acknowledge_parent_reports(record).await?;
                    projection?;
                    self.factory.finish_child_execution(record).await
                }
                ChildClosePhase::ResidentClosing(thread) => {
                    if crate::studio::agent_close::is_explicitly_closed(&thread.snapshot())? {
                        owner.attach_close_storage(&record.id).await?;
                        owner.freeze_agent_close_disposition(
                            &record.id,
                            WorkspaceRelease::Preserve,
                        )?;
                        owner.close_with_permit(&record.id, operation).await?;
                        owner.acknowledge_parent_reports(record).await?;
                        self.factory
                            .project_child_close(record, &thread.snapshot())
                            .await?;
                        self.factory.finish_child_execution(record).await
                    } else {
                        owner.close_with_permit(&record.id, operation).await?;
                        let operation = owner.agent_operation(&record.id).await;
                        Box::pin(self.recover_cold_child_close(owner, record, operation)).await
                    }
                }
                ChildClosePhase::ResidentClosedWithMarker(thread) => {
                    owner.attach_close_storage(&record.id).await?;
                    owner.freeze_agent_close_disposition(&record.id, WorkspaceRelease::Preserve)?;
                    let projection = self
                        .factory
                        .project_child_close(record, &thread.snapshot())
                        .await;
                    owner.close_with_permit(&record.id, operation).await?;
                    owner.acknowledge_parent_reports(record).await?;
                    projection?;
                    self.factory.finish_child_execution(record).await
                }
                ChildClosePhase::ResidentClosedWithoutMarker(thread) => {
                    if owner.close_storage_binding(&record.id)?.is_some() {
                        owner.close_storage_core(&record.id).await?;
                    }
                    thread.flush().await?;
                    owner.drain_observation(&record.id).await?;
                    owner.join_close_storage(&record.id).await?;
                    Box::pin(self.recover_cold_child_close(owner, record, operation)).await
                }
                ChildClosePhase::AlreadyExecutionClosed | ChildClosePhase::ColdRecovery => {
                    unreachable!("resident close only accepts a resident phase");
                }
            }
        })
    }

    /// The caller holds this identity's operation permit. A normal activation can reserve before
    /// taking that permit, so adjudicate its reservation and install the retained owner atomically.
    /// Replacing a closed owner additionally requires the caller to have drained its observation
    /// and joined its retained binding; Attached alone is not a release acknowledgement.
    pub(crate) fn install_storage_owner(
        &self,
        owner: &SessionRuntime,
        record: &crate::Thread,
        current: ThreadCurrent,
        purpose: EntryPurpose,
    ) -> Result<AgentHost, ThreadAssemblyError> {
        let (identity, binding, parent_thread) =
            self.events
                .agent_execution_identity(&record.id)
                .ok_or_else(|| ThreadAssemblyError::Identity(record.id.clone()))?;
        if &identity.session_id != owner.id()
            || parent_thread.as_ref().map(crate::ThreadId::as_str)
                != record.parent_thread_id.as_deref()
        {
            return Err(ThreadAssemblyError::Identity(record.id.clone()));
        }
        if matches!(binding, crate::AgentBinding::Acp(_)) {
            return Err(ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Acp,
            });
        }
        if current.thread_id != record.id {
            return Err(ThreadAssemblyError::Identity(record.id.clone()));
        }
        let thread = Agent::restore_without_model(current.clone().into())?
            .host()
            .clone();
        let mut state = owner.0.state();
        if state
            .session
            .activation
            .preparation(&record.id)
            .is_some_and(|preparation| preparation.settlement.is_none())
        {
            return Err(ThreadAssemblyError::Preparing(record.id.clone()));
        }
        if let Some(entry) = state.session.members.entries.get(&record.id)
            && (purpose == EntryPurpose::ReportReceiver
                || entry.native()?.thread.snapshot().lifecycle != ThreadLifecycle::Closed
                || !matches!(
                    entry.native()?.host().close_storage.as_ref(),
                    None | Some(CloseStorage::Attached(_))
                        | Some(CloseStorage::Execution { joined: true, .. })
                ))
        {
            return Err(ThreadAssemblyError::Unpublished(record.id.clone()));
        }
        let previous = state.session.members.remove_entry(&record.id);
        let cleanup = previous
            .as_ref()
            .map(|entry| entry.native().map(|native| native.cleanup.clone()))
            .transpose()?
            .unwrap_or_default();
        state.session.members.insert_entry(
            record.id.clone(),
            crate::session::AgentInstance {
                identity,
                binding,
                runtime: crate::session::AgentRuntime::Native(Box::new(
                    crate::session::NativeThreadRuntime {
                        attachment: pl_studio_session::members::NativeMemberAttachment::new(
                            crate::session::NativeHostResources {
                                resources: previous
                                    .as_ref()
                                    .and_then(|entry| {
                                        let native = entry.native().ok()?;
                                        Some(native.host().resources.clone())
                                    })
                                    .unwrap_or_default(),
                                workspace_usage: previous.as_ref().and_then(|entry| {
                                    entry.native().ok()?.host().workspace_usage.clone()
                                }),
                                close_storage: Some(CloseStorage::Pending {
                                    record: Box::new(record.clone()),
                                    current: Box::new(current),
                                }),
                            },
                        ),
                        purpose,
                        published_resources_closed: previous.as_ref().is_some_and(|entry| {
                            entry
                                .native()
                                .is_ok_and(|native| native.published_resources_closed)
                        }),
                        workspace_disposition: previous
                            .as_ref()
                            .and_then(|entry| entry.native().ok()?.workspace_disposition),
                        cleanup,
                        execution: any_agent::thread::input::InputDriverOptions {
                            max_model_steps:
                                crate::studio::StudioThreadFactory::CHILD_MODEL_STEP_LIMIT,
                        },
                        incarnation: Arc::new(()),
                        parent_id: record.parent_thread_id.clone(),
                        ready: false,
                        thread: thread.clone(),
                    },
                )),
            },
        );
        drop(state);
        Ok(thread)
    }
}
