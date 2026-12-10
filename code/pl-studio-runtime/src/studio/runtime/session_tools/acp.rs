//! Bot-facing adaptation of a product member, without taking the ACP observer.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{InteractionDecision, InteractionInput, StudioRuntime, question_summary};
use crate::{
    AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID as PLAN_QUESTION, AcpBusinessSnapshot,
    AcpHostInteractionAnswer, AcpPendingInteraction, AcpSessionTarget, AcpSubmitComposerRequest,
    AcpWorkflowStateSnapshot, AgentBackend, ComposerAttachmentSource, InteractionStatus,
    SessionDirectoryRow, ThreadStatus, UserInputAnswer, UserQuestion,
    studio::runtime::SessionReadOwner,
    studio::runtime::acp_business::{AcpResources, PermissionDecision},
};
use pl_acp::session::{PendingPermission, PermissionId, schema::PermissionOptionKind};
use pl_tool::request_user_input::UserQuestionOption;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub(super) fn directory_row(
    product: &SessionReadOwner,
    session: &str,
) -> Result<Option<SessionDirectoryRow>> {
    Ok(product.directory.read_thread_metadata(session, "")?.row)
}

pub(super) fn resident(
    product: &SessionReadOwner,
    row: &SessionDirectoryRow,
) -> Result<Option<Resident>> {
    let Some(owner) = product.session_of(&row.thread_id) else {
        return Ok(None);
    };
    let Some(resources) = owner.resident_acp(&row.thread_id)? else {
        return Ok(None);
    };
    if resources.cancellation.is_cancelled()
        || resources.session().is_err()
        || resources
            .session()?
            .completion_changes()
            .has_changed()
            .is_err()
    {
        return Ok(None);
    }
    ensure!(
        owner.acp_identity(&row.thread_id).is_some_and(|identity| {
            identity.session_id.as_str() == row.session_id
                && identity.agent_id.as_str() == row.agent_id
        }),
        "session changed while locating its resident owner"
    );
    Ok(Some(Resident {
        target: AcpSessionTarget {
            session_id: row.session_id.clone(),
            agent_id: row.agent_id.clone(),
            thread_id: row.thread_id.clone(),
            instance: resources.instance,
        },
        resources,
    }))
}

pub(super) struct Resident {
    pub(super) target: AcpSessionTarget,
    pub(super) resources: Arc<AcpResources>,
}

impl Resident {
    pub(super) async fn snapshot(&self, product: &SessionReadOwner) -> Result<AcpBusinessSnapshot> {
        product
            .acp_session_snapshot(self.target.clone())
            .await
            .map_err(business_error)
    }

    pub(super) fn status(
        &self,
        snapshot: &AcpBusinessSnapshot,
        pending: bool,
    ) -> Result<ThreadStatus> {
        use pl_acp::session::PromptActivity;
        let activity = *self.resources.session()?.activity_changes().borrow();
        Ok(match activity {
            Some(PromptActivity::Cancelling) => ThreadStatus::Cancelling,
            _ if snapshot.closing => ThreadStatus::Closing,
            Some(PromptActivity::WaitingInteraction) => ThreadStatus::WaitingInteraction,
            _ if pending => ThreadStatus::WaitingInteraction,
            Some(PromptActivity::Running) => ThreadStatus::Running,
            None if snapshot.active_run.is_some() => ThreadStatus::Running,
            None if snapshot.ready => ThreadStatus::Idle,
            None => ThreadStatus::Queued,
        })
    }
}

pub(super) fn check_read(product: &SessionReadOwner, row: &SessionDirectoryRow) -> Result<()> {
    product.ensure_member_read_access(&row.thread_id, &row.workspace_id)
}

pub(super) fn is_acp(row: &SessionDirectoryRow) -> bool {
    matches!(row.backend, AgentBackend::Acp { .. })
}

pub(super) fn business_error(error: crate::AcpBusinessFailure) -> anyhow::Error {
    let message = error.message.clone();
    anyhow::Error::new(error).context(message)
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(super) enum InteractionKey {
    Question { id: String },
    Plan { id: String },
    Permission { instance: u64, sequence: u64 },
}

impl InteractionKey {
    pub(super) fn encode(&self, resident: &Resident) -> Result<String> {
        super::content::encode(&(
            &resident.target.thread_id,
            &resident.resources.generation,
            self,
        ))
    }

    pub(super) fn decode(encoded: &str, resident: &Resident) -> Result<Self> {
        let (thread_id, generation, key): (String, String, Self) =
            super::content::decode(encoded).context("invalid interaction identity")?;
        ensure!(
            thread_id == resident.target.thread_id && generation == resident.resources.generation,
            "interaction belongs to another session or is no longer pending in this instance"
        );
        Ok(key)
    }
}

struct HostInteraction<'a> {
    key: InteractionKey,
    questions: Vec<UserQuestion>,
    purpose: Value,
    revision: u64,
    document: Option<&'a crate::plan_tool::AgentSessionPlanDocument>,
}

impl<'a> HostInteraction<'a> {
    fn pending(workflow: &'a AcpWorkflowStateSnapshot) -> Result<Option<Self>> {
        Ok(Some(match workflow.pending_interaction.as_ref() {
            None => return Ok(None),
            Some(AcpPendingInteraction::Question { id, questions }) => Self {
                key: InteractionKey::Question { id: id.clone() },
                questions: questions.clone(),
                purpose: json!({"kind": "general"}),
                revision: 0,
                document: None,
            },
            Some(AcpPendingInteraction::PlanConfirmation { id }) => {
                let plan = workflow.plan.as_ref().context("pending plan is missing")?;
                let document = plan
                    .document
                    .as_ref()
                    .context("pending plan document is missing")?;
                let key = InteractionKey::Plan { id: id.clone() };
                let questions = vec![UserQuestion {
                    id: PLAN_QUESTION.into(),
                    header: "Plan confirmation".into(),
                    question: "Approve the plan or request revision.".into(),
                    options: Some(vec![
                        UserQuestionOption {
                            label: "Approve".into(),
                            description: "Approve this plan for implementation.".into(),
                        },
                        UserQuestionOption {
                            label: "Revise".into(),
                            description: "Request changes with feedback.".into(),
                        },
                    ]),
                }];
                Self {
                    key,
                    questions,
                    purpose: json!({
                        "kind": "agentSessionPlanConfirmation",
                        "data": {
                            "expectedRevision": plan.revision,
                            "planHash": document.content_hash,
                        },
                    }),
                    revision: plan.revision,
                    document: Some(document),
                }
            }
        }))
    }

    fn summary(&self, resident: &Resident) -> Result<Value> {
        Ok(json!({
            "interactionId": self.key.encode(resident)?,
            "revision": self.revision,
            "status": InteractionStatus::Pending.as_str(),
            "kind": "userInput",
            "purpose": self.purpose,
            "summary": question_summary(&self.questions),
        }))
    }
}

pub(super) fn pending_summary(
    product: &SessionReadOwner,
    resident: &Resident,
    snapshot: &AcpBusinessSnapshot,
) -> Result<Vec<Value>> {
    let mut summaries = Vec::new();
    if let Some(workflow) = &snapshot.workflow_state
        && let Some(interaction) = HostInteraction::pending(workflow)?
    {
        summaries.push(interaction.summary(resident)?);
    }
    for permission in protocol_permissions(product, resident)? {
        summaries.push(permission_summary(resident, &permission)?);
    }
    Ok(summaries)
}

fn protocol_permissions(
    product: &SessionReadOwner,
    resident: &Resident,
) -> Result<Vec<PendingPermission>> {
    product
        .acp_pending_permissions(&resident.target)
        .map_err(business_error)
}

fn pending_permission(
    product: &SessionReadOwner,
    resident: &Resident,
    id: PermissionId,
) -> Result<PendingPermission> {
    protocol_permissions(product, resident)?
        .into_iter()
        .find(|permission| permission.id == id)
        .context("interaction is not pending")
}

fn permission_summary(resident: &Resident, permission: &PendingPermission) -> Result<Value> {
    let fields = &permission.request.tool_call.fields;
    let key = InteractionKey::Permission {
        instance: permission.id.instance,
        sequence: permission.id.sequence,
    };
    Ok(json!({
        "interactionId": key.encode(resident)?,
        "revision": 0,
        "status": InteractionStatus::Pending.as_str(),
        "kind": "toolApproval",
        "purpose": {"kind": "general"},
        "summary": {"tool": fields.name.as_ref().or(fields.title.as_ref())},
    }))
}

pub(super) async fn read_interaction(
    runtime: &StudioRuntime,
    row: &SessionDirectoryRow,
    args: &InteractionInput,
) -> Result<Value> {
    let product = runtime.session_reads();
    let resident = resident(product, row)?.context("session is not open")?;
    if let InteractionKey::Permission { instance, sequence } =
        InteractionKey::decode(&args.interaction_id, &resident)?
    {
        let permission =
            pending_permission(product, &resident, PermissionId { instance, sequence })?;
        let mut summary = permission_summary(&resident, &permission)?;
        summary["sessionId"] = json!(args.session_id);
        let fields = &permission.request.tool_call.fields;
        let request = crate::ToolApprovalRequest {
            name: fields
                .name
                .clone()
                .or_else(|| fields.title.clone())
                .unwrap_or_default(),
            arguments: fields.raw_input.clone().unwrap_or(Value::Null),
            working_directory: None,
            parent_agent_id: None,
        };
        summary["detail"] = json!({"request": request});
        return Ok(summary);
    }
    let snapshot = resident.snapshot(product).await?;
    let interaction = snapshot
        .workflow_state
        .as_ref()
        .map(HostInteraction::pending)
        .transpose()?
        .flatten()
        .context("interaction is not pending")?;
    let mut summary = interaction.summary(&resident)?;
    ensure!(
        summary["interactionId"] == args.interaction_id,
        "interaction is not pending"
    );
    summary["sessionId"] = json!(args.session_id);
    let mut detail = json!({"questions": interaction.questions});
    if let Some(document) = interaction.document {
        detail["questions"][0]["question"] = json!(document.markdown);
        detail["plan"] = json!(document);
    }
    summary["detail"] = detail;
    Ok(summary)
}

pub(super) async fn resolve(
    runtime: &StudioRuntime,
    row: &SessionDirectoryRow,
    args: &InteractionInput,
    decision: InteractionDecision,
    cancellation: &CancellationToken,
) -> Result<InteractionStatus> {
    let product = runtime.session_reads();
    let resident = resident(product, row)?.context("session is not open")?;
    let key = InteractionKey::decode(&args.interaction_id, &resident)?;
    ensure!(
        !cancellation.is_cancelled(),
        "session tool cancelled before resolution"
    );
    if let InteractionKey::Permission { instance, sequence } = key {
        let id = PermissionId { instance, sequence };
        let decision = match decision {
            InteractionDecision::ToolApproval { approve, reason } => Some(PermissionDecision {
                approved: approve,
                reason: reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|reason| !reason.is_empty())
                    .map(str::to_owned),
            }),
            _ => None,
        };
        let Some(permission) = protocol_permissions(product, &resident)?
            .into_iter()
            .find(|permission| permission.id == id)
        else {
            return resident.resources.replay_permission(id, decision.as_ref());
        };
        let decision = decision.context("decision does not match this interaction")?;
        // A new denial requires a reason. Terminal replay compares the
        // recorded decision instead, including a desktop denial without one.
        super::validate_approval_reason(decision.approved, decision.reason.as_deref())?;
        let kind = if decision.approved {
            PermissionOptionKind::AllowOnce
        } else {
            PermissionOptionKind::RejectOnce
        };
        let options = &permission.request.options;
        // Malformed duplicate IDs must not let an "once" selection identify a
        // persistent choice on the wire.
        let option = options.iter().find(|option| {
            option.kind == kind
                && !options
                    .iter()
                    .any(|other| other.option_id == option.option_id && other.kind != kind)
        });
        ensure!(
            !decision.approved || option.is_some(),
            "ACP peer did not offer an unambiguous AllowOnce option"
        );
        ensure!(
            !cancellation.is_cancelled(),
            "session tool cancelled before resolution"
        );
        let result = runtime
            .decide_acp_permission(
                resident.target,
                id,
                option.map(|option| option.option_id.clone()),
                decision.clone(),
            )
            .await;
        return match result {
            Ok(()) => Ok(InteractionStatus::Resolved),
            Err(error) if error.kind == crate::AcpBusinessFailureKind::Stale => {
                resident.resources.replay_permission(id, Some(&decision))
            }
            Err(error) => Err(business_error(error)),
        };
    }
    let (id, answer) = match (key, decision) {
        (InteractionKey::Question { id }, InteractionDecision::Answer(answers)) => (
            id,
            Some(AcpHostInteractionAnswer::Question {
                answers: answers
                    .into_iter()
                    .map(|(id, answers)| (id, UserInputAnswer { answers }))
                    .collect(),
            }),
        ),
        (InteractionKey::Plan { id }, InteractionDecision::ApprovePlan) => {
            (id, Some(AcpHostInteractionAnswer::ApprovePlan))
        }
        (InteractionKey::Plan { id }, InteractionDecision::RevisePlan(feedback)) => {
            (id, Some(AcpHostInteractionAnswer::RevisePlan { feedback }))
        }
        (InteractionKey::Question { id } | InteractionKey::Plan { id }, _) => (id, None),
        (InteractionKey::Permission { .. }, _) => unreachable!("handled protocol permission"),
    };
    if let Some(status) = resident
        .resources
        .replay_host_interaction(&id, answer.as_ref())?
    {
        return Ok(status);
    }
    let answer = answer.context("decision does not match this interaction")?;
    ensure!(
        !cancellation.is_cancelled(),
        "session tool cancelled before resolution"
    );
    runtime
        .answer_acp_host_interaction(resident.target, id, answer)
        .await
        .map_err(business_error)?;
    Ok(InteractionStatus::Resolved)
}

fn recovery_error(error: anyhow::Error) -> anyhow::Error {
    let code = error
        .downcast_ref::<crate::AcpBusinessFailure>()
        .and_then(|failure| failure.rpc_code);
    match code {
        Some(code) => error.context(format!(
            "could not recover the existing ACP session: peer rejected recovery (ACP RPC {code})"
        )),
        None => error.context("could not recover the existing ACP session"),
    }
}

pub(super) async fn send(
    runtime: &StudioRuntime,
    row: &SessionDirectoryRow,
    cancellation: &CancellationToken,
    operation_id: &str,
    text: String,
    attachments: Vec<ComposerAttachmentSource>,
) -> Result<bool> {
    ensure!(row.is_root_row(), "messages can only target a root session");
    let (identity, _, _) = runtime
        .agent_facility
        .directory_state
        .agent_execution_identity(&row.thread_id)
        .context("session is missing")?;
    let product = runtime.session_reads();
    let target = match resident(product, row)? {
        Some(resident) => resident.target,
        None => {
            check_read(product, row)?;
            tokio::select! {
                biased;
                () = cancellation.cancelled() => anyhow::bail!("session message cancelled before recovery"),
                result = runtime.recover_acp_session_for_session_tools(row) =>
                    result.map_err(recovery_error)?,
            }
        }
    };
    let snapshot = runtime
        .acp_session_snapshot(target.clone())
        .await
        .map_err(business_error)?;
    ensure!(
        snapshot.ready && !snapshot.closing,
        "target session is not ready for input"
    );
    let duplicate = runtime
        .read_acp_first_input_receipt(&identity, operation_id)?
        .is_some_and(|(previous, _)| previous == target);
    ensure!(
        !cancellation.is_cancelled(),
        "session message cancelled before submission"
    );
    // The Composer checks the input fingerprint on replay, and owns cancellation,
    // attachment delivery and atomic replacement against this exact run.
    runtime
        .acp_submit_composer_request(AcpSubmitComposerRequest {
            target,
            operation_id: operation_id.into(),
            text,
            attachments,
            expected_active_run: snapshot.active_run,
        })
        .await
        .map_err(business_error)?;
    Ok(duplicate)
}
