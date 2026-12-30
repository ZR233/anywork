//! One caller-relative read model. Runtime facts win over reservations, which
//! win over cold directory facts. A failed observation never changes ownership.
use super::*;
use crate::{AgentThreadIdentity, ThreadStatus};
use any_agent::thread::{ThreadLifecycle, ThreadSnapshot, input::InputState, task::TaskStatus};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_id: Option<String>,
    residency: Residency,
    lifecycle: Lifecycle,
    activity: Activity,
    actions: Vec<Action>,
    #[serde(flatten)]
    diagnostics: Value,
}

#[derive(Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Residency {
    Preparing,
    Resident,
    Cold,
}

#[derive(Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Lifecycle {
    Preparing,
    Open,
    CloseRequested,
    Closing,
    Closed,
    CloseFailed,
    Unknown,
}

#[derive(Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Activity {
    Idle,
    Queued,
    Running,
    WaitingInteraction,
    Cancelling,
    Faulted,
    Unknown,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    Send,
    Interrupt,
    Close,
}

impl StudioAgentHost {
    pub(super) async fn list_members(
        &self,
        context: &AgentCallContext,
    ) -> Result<Vec<Value>, ControlError> {
        let caller = self.caller(context)?;
        let owner = self.owner()?;
        let (mut members, external, services) = {
            let state = owner.0.state();
            if state.session.close.closing {
                return Err(ControlError::Closed);
            }
            let directory = control_directory(&state);
            let path = state.session.control_ancestry(directory, &caller)?;
            let root = path.last().ok_or(ControlError::Ancestry)?;
            let mut rows = preparing_members(&state, root)?;
            let mut external = Vec::new();
            for (id, entry) in state.session.members.iter() {
                let path = state.session.control_ancestry(directory, id)?;
                if path.last() != Some(root) {
                    continue;
                }
                let identity = entry.identity();
                let sealed = state.session.close.is_sealed(id);
                let descendant = path.iter().skip(1).any(|ancestor| ancestor == &caller);
                match &entry.runtime {
                    AgentRuntime::Native(native) => {
                        let snapshot = native.thread.snapshot();
                        let mut row =
                            if !native.ready && snapshot.lifecycle == ThreadLifecycle::Open {
                                Member::preparing(
                                    identity.agent_id.to_string(),
                                    identity.parent_agent_id.as_ref().map(ToString::to_string),
                                )
                            } else {
                                native_member(
                                    identity,
                                    &snapshot,
                                    sealed,
                                    native.attachment.resources.direct_report.get().is_some(),
                                )
                            };
                        row.scope(&self.identity, descendant);
                        rows.insert(identity.agent_id.to_string(), row);
                    }
                    AgentRuntime::Acp(resources) => {
                        external.push((identity.clone(), resources.clone(), sealed, descendant));
                    }
                }
            }
            (rows, external, state.host.agent_services.clone())
        };
        // Never wait on the peer, inspect a report slot or re-enter the
        // directory while holding the Session registry lock.
        for (identity, resources, sealed, descendant) in external {
            let mut row = external_member(&identity, &resources, sealed).await;
            row.scope(&self.identity, descendant);
            members.insert(row.id.clone(), row);
        }
        if let Some(services) = services {
            for (member, requested, close_status) in services
                .product
                .directory_rows_for_root(&caller)
                .map_err(service_error)?
            {
                if member.session_id != self.identity.session_id.as_str()
                    || members.contains_key(&member.agent_id)
                {
                    continue;
                }
                let mut row = cold_member(member, requested, close_status);
                let descendant = self.identity.parent_agent_id.is_none() && row.parent_id.is_some();
                row.scope(&self.identity, descendant);
                members.insert(row.id.clone(), row);
            }
        }
        self.caller(context)?;
        members
            .into_values()
            .map(|row| serde_json::to_value(row).map_err(ControlError::service))
            .collect()
    }
}

fn preparing_members(state: &State, root: &str) -> Result<BTreeMap<String, Member>, ControlError> {
    let mut rows = BTreeMap::new();
    let reservations = state
        .session
        .unpublished_children()
        .map(|(id, child)| (id, Some(child.parent.as_str())));
    let activations = state
        .session
        .activation
        .preparations()
        .map(|(id, prep)| (id, prep.parent_id.as_deref()));
    for (id, parent) in reservations.chain(activations) {
        let Some(parent) = parent else { continue };
        let directory = control_directory(state);
        if state
            .session
            .control_ancestry(directory, parent)?
            .last()
            .is_none_or(|ancestor| ancestor != root)
        {
            continue;
        }
        let identity = state
            .session
            .members
            .get(id)
            .map(|entry| entry.identity().clone())
            .or_else(|| {
                state
                    .session
                    .activation
                    .pending_activation(id)
                    .map(|pending| pending.agent.clone())
            })
            .or_else(|| {
                directory?
                    .agent_execution_identity(id)
                    .map(|(identity, _, _)| identity)
            });
        // An unpublished new child reserves its AgentId with the ThreadId.
        // Restores instead use the directory's distinct, durable AgentId.
        let member =
            identity.map_or_else(|| id.to_owned(), |identity| identity.agent_id.to_string());
        let parent = state
            .session
            .members
            .get(parent)
            .map(|entry| entry.identity().agent_id.to_string())
            .or_else(|| {
                directory?
                    .agent_execution_identity(parent)
                    .map(|(identity, _, _)| identity.agent_id.to_string())
            })
            .ok_or_else(|| ControlError::Missing(parent.into()))?;
        rows.insert(member.clone(), Member::preparing(member, Some(parent)));
    }
    Ok(rows)
}

impl Member {
    fn preparing(id: String, parent_id: Option<String>) -> Self {
        Self {
            id,
            parent_id,
            residency: Residency::Preparing,
            lifecycle: Lifecycle::Preparing,
            activity: Activity::Unknown,
            actions: Vec::new(),
            diagnostics: json!({}),
        }
    }
}

fn native_member(
    identity: &AgentThreadIdentity,
    snapshot: &ThreadSnapshot,
    sealed: bool,
    one_shot: bool,
) -> Member {
    let mut diagnostics = json!({
        "backend":"native",
        "pendingInputs":snapshot.inputs.iter().filter(|input| input.state == InputState::Pending).count(),
        "runningTasks":snapshot.tasks.values().filter(|task| task.status == TaskStatus::Running).count()
    });
    if let Some(turn) = snapshot.turns.last() {
        diagnostics["lastTurn"] = json!(turn);
    }
    let (lifecycle, activity) = match native_facts(snapshot, &mut diagnostics) {
        Ok(facts) => facts,
        Err(error) => return Member::unobserved(identity, diagnostics, error),
    };
    let mut row = Member::resident(identity, lifecycle, activity, diagnostics);
    row.offer(
        !sealed && !one_shot,
        !sealed && snapshot.execution.is_some(),
    );
    row
}

fn native_facts(
    snapshot: &ThreadSnapshot,
    diagnostics: &mut Value,
) -> anyhow::Result<(Lifecycle, Activity)> {
    if let Some((profile, _)) = crate::studio::model_route::saved_profile(snapshot)? {
        diagnostics["frozenModel"] = json!(crate::studio::delegation::profile_model(&profile));
    }
    if let Some(settings) = crate::studio::delegation::saved(snapshot)? {
        diagnostics["delegationMode"] = json!(settings.mode);
        diagnostics["delegationPreference"] = json!(settings.preference);
    }
    use pl_studio_session::{agent_close, thread_projection};
    let lifecycle = match snapshot.lifecycle {
        ThreadLifecycle::Closing => Lifecycle::Closing,
        ThreadLifecycle::Closed => Lifecycle::Closed,
        ThreadLifecycle::Open if agent_close::is_explicitly_closed(snapshot)? => {
            Lifecycle::CloseRequested
        }
        ThreadLifecycle::Open => Lifecycle::Open,
    };
    let activity = match thread_projection::status(snapshot) {
        _ if lifecycle != Lifecycle::Open => Activity::Unknown,
        ThreadStatus::Idle if snapshot.execution.is_some() => Activity::Running,
        status => Activity::from_status(status),
    };
    Ok((lifecycle, activity))
}

fn service_error(error: anyhow::Error) -> ControlError {
    ControlError::service(super::super::owner::ServiceError(error))
}

async fn external_member(
    identity: &AgentThreadIdentity,
    resources: &AcpResources,
    sealed: bool,
) -> Member {
    let mut diagnostics = json!({"backend":"acp", "hostMcp":resources.host_mcp_status().await});
    if let Some(error) = resources.delivery_error() {
        diagnostics["deliveryError"] = error.into();
    }
    let (snapshot, activity) = match resources.collaboration_snapshot() {
        Ok(cut) => cut,
        Err(error) => return Member::unobserved(identity, diagnostics, error),
    };
    let closing = snapshot.closing || resources.cancellation.is_cancelled();
    let pending = snapshot
        .last_completed
        .as_ref()
        .is_some_and(|done| resources.report_pending(done));
    if let Some(run) = snapshot.active_run {
        diagnostics["activeRun"] = json!({"instance":run.instance, "sequence":run.sequence});
    }
    if let Some(done) = snapshot.last_completed
        && resources.direct_report.is_none()
    {
        let result = match done.result {
            Ok(response) => json!({"ok":response}),
            Err(error) => json!({"error":error}),
        };
        diagnostics["lastCompleted"] = json!({
            "run":{"instance":done.run.instance, "sequence":done.run.sequence},
            "completionSequence":done.completion_sequence, "result":result,
            "summary":done.summary, "truncated":done.truncated,
        });
    }
    let ready = snapshot.ready && resources.ensure_input_ready().is_ok();
    let lifecycle = if closing {
        Lifecycle::Closing
    } else if !ready {
        Lifecycle::Preparing
    } else {
        Lifecycle::Open
    };
    let current = if lifecycle == Lifecycle::Open {
        Activity::from_external(&activity)
    } else {
        Activity::Unknown
    };
    let mut row = Member::resident(identity, lifecycle, current, diagnostics);
    let send = !sealed
        && resources.direct_report.is_none()
        && !pending
        && !snapshot.config_pending
        && snapshot.active_run.is_none()
        && snapshot.stopping_run.is_none();
    row.offer(
        send,
        !sealed && AcpResources::interrupt_target(&activity).is_some(),
    );
    row
}

fn cold_member(
    member: crate::SessionDirectoryRow,
    requested: bool,
    close_status: Option<ThreadStatus>,
) -> Member {
    let mut diagnostics = json!({
        "delegationMode":member.delegation_mode,
        "delegationPreference":member.delegation_preference,
    });
    let (lifecycle, activity) = match member.backend {
        crate::AgentBackend::Native { config, status } => {
            diagnostics["backend"] = "native".into();
            if let Some(route) = config.route {
                diagnostics["frozenModel"] = json!(route);
            }
            cold_native(status, requested)
        }
        crate::AgentBackend::Acp { .. } => {
            diagnostics["backend"] = "acp".into();
            (
                match close_status {
                    Some(ThreadStatus::Closed) => Lifecycle::Closed,
                    Some(ThreadStatus::Closing) => Lifecycle::Closing,
                    Some(ThreadStatus::CloseFailed) => Lifecycle::CloseFailed,
                    _ if requested => Lifecycle::CloseRequested,
                    _ => Lifecycle::Open,
                },
                Activity::Unknown,
            )
        }
    };
    let mut row = Member {
        id: member.agent_id,
        parent_id: member.parent_agent_id,
        residency: Residency::Cold,
        lifecycle,
        activity,
        actions: Vec::new(),
        diagnostics,
    };
    row.offer(!member.archived, false);
    row
}

fn cold_native(status: ThreadStatus, requested: bool) -> (Lifecycle, Activity) {
    let lifecycle = match status {
        ThreadStatus::Closed => Lifecycle::Closed,
        ThreadStatus::CloseFailed => Lifecycle::CloseFailed,
        ThreadStatus::Closing => Lifecycle::Closing,
        _ if requested => Lifecycle::CloseRequested,
        _ => Lifecycle::Open,
    };
    // A saved running status cannot attest to a current execution.
    let activity = if lifecycle == Lifecycle::Open && status == ThreadStatus::Idle {
        Activity::Idle
    } else {
        Activity::Unknown
    };
    (lifecycle, activity)
}

impl Member {
    // Observation is per member. Keep its registered identity and actual
    // diagnostics, but never offer send or interrupt based on a partial cut.
    fn unobserved(
        identity: &AgentThreadIdentity,
        mut diagnostics: Value,
        error: anyhow::Error,
    ) -> Self {
        diagnostics["snapshotError"] = error.to_string().into();
        Self::resident(identity, Lifecycle::Unknown, Activity::Unknown, diagnostics)
    }

    fn resident(
        identity: &AgentThreadIdentity,
        lifecycle: Lifecycle,
        activity: Activity,
        diagnostics: Value,
    ) -> Self {
        Self {
            id: identity.agent_id.to_string(),
            parent_id: identity.parent_agent_id.as_ref().map(ToString::to_string),
            residency: Residency::Resident,
            lifecycle,
            activity,
            actions: Vec::new(),
            diagnostics,
        }
    }

    fn offer(&mut self, send: bool, interrupt: bool) {
        if self.lifecycle == Lifecycle::Open {
            if send {
                self.actions.push(Action::Send);
            }
            if interrupt && self.activity != Activity::Cancelling {
                self.actions.push(Action::Interrupt);
            }
        }
    }

    /// Only hints. Command admission still checks the original instance,
    /// ancestry, archive, workspace and exact execution after acquiring permits.
    fn scope(&mut self, caller: &AgentThreadIdentity, descendant: bool) {
        let direct = self.parent_id.as_deref() == Some(caller.agent_id.as_str());
        self.actions.retain(|action| match action {
            Action::Send => direct,
            Action::Interrupt => descendant,
            Action::Close => false,
        });
        if descendant
            && caller.parent_agent_id.is_none()
            && self.residency != Residency::Preparing
            && !matches!(self.lifecycle, Lifecycle::Closed | Lifecycle::Closing)
        {
            self.actions.push(Action::Close);
        }
    }
}

impl Activity {
    fn from_status(status: ThreadStatus) -> Self {
        match status {
            ThreadStatus::Idle => Self::Idle,
            ThreadStatus::Queued => Self::Queued,
            ThreadStatus::Running => Self::Running,
            ThreadStatus::WaitingInteraction => Self::WaitingInteraction,
            ThreadStatus::Cancelling => Self::Cancelling,
            ThreadStatus::Faulted => Self::Faulted,
            ThreadStatus::Closed | ThreadStatus::Closing | ThreadStatus::CloseFailed => {
                Self::Unknown
            }
        }
    }

    fn from_external(activity: &crate::AcpSessionActivity) -> Self {
        use crate::AcpSessionActivity as A;
        match activity {
            A::Idle | A::Completed { .. } | A::Cancelled => Self::Idle,
            A::Running { .. } | A::Waking | A::Parked { .. } => Self::Running,
            A::WaitingInteraction { .. } => Self::WaitingInteraction,
            A::Stopping { .. } => Self::Cancelling,
            A::Failed { .. } => Self::Faulted,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_acp_only_reports_closed_with_terminal_progress() {
        for (progress, expected) in [
            (None, "closeRequested"),
            (Some(ThreadStatus::Closing), "closing"),
            (Some(ThreadStatus::CloseFailed), "closeFailed"),
            (Some(ThreadStatus::Closed), "closed"),
        ] {
            let mut member = directory_row(ThreadStatus::Idle);
            member.backend = crate::AgentBackend::Acp {
                reference: crate::AcpSessionReference {
                    account_id: "account".into(),
                    acp_session_id: "external".into(),
                    cwd: "/workspace".into(),
                },
            };
            let value = serde_json::to_value(cold_member(member, true, progress)).unwrap();
            assert_eq!(value["lifecycle"]["kind"], expected);
            assert_eq!(value["activity"]["kind"], "unknown");
            assert_eq!(value["actions"], json!([]));
        }
    }

    #[test]
    fn cold_native_does_not_inherit_counts_or_a_previous_execution() {
        for (status, requested, lifecycle, activity) in [
            (ThreadStatus::Idle, false, "open", "idle"),
            (ThreadStatus::Running, false, "open", "unknown"),
            (ThreadStatus::WaitingInteraction, false, "open", "unknown"),
            (ThreadStatus::Idle, true, "closeRequested", "unknown"),
            (ThreadStatus::CloseFailed, true, "closeFailed", "unknown"),
            (ThreadStatus::Closed, true, "closed", "unknown"),
        ] {
            let row = cold_member(directory_row(status), requested, None);
            let value = serde_json::to_value(row).unwrap();
            assert_eq!(value["residency"], "cold");
            assert_eq!(value["lifecycle"]["kind"], lifecycle);
            assert_eq!(value["activity"]["kind"], activity);
            for field in ["pendingInputs", "runningTasks", "lastTurn", "activeRun"] {
                assert!(value.get(field).is_none(), "{field} must be unobserved");
            }
            assert_eq!(
                value["actions"],
                if requested {
                    json!([])
                } else {
                    json!(["send"])
                }
            );
        }
    }

    #[test]
    fn parked_execution_uses_origin_unless_an_exact_interaction_is_active() {
        use crate::{AcpRunId, AcpSessionActivity as Work};
        let origin = AcpRunId {
            instance: 77,
            sequence: 3,
        };
        let prompt = AcpRunId {
            instance: 77,
            sequence: 4,
        };
        for (work, expected) in [
            (Work::Parked { run: origin }, Some(origin)),
            (
                Work::WaitingInteraction {
                    prompt_run: None,
                    parked_run: Some(origin),
                },
                Some(origin),
            ),
            (
                Work::WaitingInteraction {
                    prompt_run: Some(prompt),
                    parked_run: Some(origin),
                },
                Some(prompt),
            ),
            (
                Work::WaitingInteraction {
                    prompt_run: None,
                    parked_run: None,
                },
                None,
            ),
            (Work::Stopping { run: prompt }, None),
            (Work::Waking, None),
            (Work::Cancelled, None),
        ] {
            assert_eq!(
                AcpResources::interrupt_target(&work).map(|run| (run.instance, run.sequence)),
                expected.map(|run| (run.instance, run.sequence)),
            );
        }
    }

    fn directory_row(status: ThreadStatus) -> crate::SessionDirectoryRow {
        crate::SessionDirectoryRow {
            session_id: "session".into(),
            agent_id: "child".into(),
            parent_agent_id: Some("root".into()),
            thread_id: "different-thread".into(),
            workspace_id: "workspace".into(),
            title: "cold".into(),
            mode: None,
            workspace_mode: crate::ThreadWorkspaceMode::Local,
            delegation_mode: Default::default(),
            delegation_preference: Default::default(),
            workspace_path: "/workspace".into(),
            role: "executor".into(),
            backend: crate::AgentBackend::Native {
                config: crate::NativeAgentConfig {
                    route: None,
                    system_instructions: None,
                },
                status,
            },
            acp_activity: None,
            created_at: 1,
            updated_at: 1,
            last_user_message_at: None,
            archived: false,
        }
    }
}
