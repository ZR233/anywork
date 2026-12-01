//! 唯一的产品元数据编码：头部与不含流式正文的描述，不接受旧 ExecutionItem 内存外壳。

use crate::chat::ChatError;
use crate::{
    AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID, ThreadAgentState, ThreadContentLifecycle,
    ThreadInferenceState, ThreadToolOutput, ThreadToolState, ThreadToolUserInput,
    ThreadToolUserInputState, TurnState, UserInputAnswer, UserInputResolution,
};
use crate::{ExecutionItem, ExecutionShape};
use anyhow::Result;

use super::payload::{
    AgentDescriptor, AgentOutcome, AnswerDescriptor, ContentOutcome, InferenceDescriptor,
    InferenceOutcome, ItemDescriptor, PlanDecision, PlanDescriptor, QuestionDescriptor,
    RawDescriptor, RawPayloadDescriptor, TextDescriptor, ThinkingDescriptor, ToolDescriptor,
    ToolInvocation, ToolOutputDescriptor, ToolState, TurnDescriptor, TurnOutcome,
    UserInputDescriptor, UserInputState,
};
use crate::plan_tool::{
    TOOL_PLAN_SUBMIT, TOOL_PLAN_TRANSITION,
    state::{AgentSessionPlanConfirmationDecision, confirmation_decision},
};
use crate::thread_assembler::encode_interaction_key;

pub(super) const PLAN_DOCUMENT_FIELD: &str = "plan.document";
pub(super) const PLAN_FEEDBACK_FIELD: &str = "plan.feedback";

/// Frozen Plan facts shared by metadata and the completion field codec.
pub(super) struct PlanCompletion {
    pub descriptor: PlanDescriptor,
    pub document: Option<String>,
    pub feedback: Option<String>,
}

/// Extract only facts belonging to this completed interaction, never the current Plan.
pub(super) fn plan_completion(item: &ExecutionItem) -> Result<Option<PlanCompletion>> {
    let ExecutionShape::Tool(tool) = item.state() else {
        return Ok(None);
    };
    if tool.invocation().name() != TOOL_PLAN_SUBMIT
        && tool.invocation().name() != TOOL_PLAN_TRANSITION
    {
        return Ok(None);
    }
    let Some(input) = tool.user_input() else {
        return Ok(None);
    };
    if matches!(input.state(), ThreadToolUserInputState::Pending) {
        return Err(nonterminal());
    }
    if !tool.state().is_terminal() {
        return Err(nonterminal());
    }
    let mut questions = input
        .questions()
        .iter()
        .filter(|q| q.id == AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID);
    let question = questions.next();
    if questions.next().is_some() {
        return Err(ChatError::Conflict("duplicate plan confirmation question".into()).into());
    }
    let document = question
        .filter(|q| !q.is_secret)
        .map(|q| q.question.clone());
    let identity = input.plan_document();
    if let (Some(document), Some(identity)) = (&document, identity)
        && any_agent::context::content_hash(document.as_bytes()) != identity.content_hash
    {
        return Err(
            ChatError::Conflict("plan document hash does not match confirmation".into()).into(),
        );
    }
    let (decision, feedback) = match input.state() {
        ThreadToolUserInputState::Cancelled => (PlanDecision::Cancelled, None),
        ThreadToolUserInputState::Resolved(resolved) => {
            let answers: Vec<_> = resolved
                .answers()
                .iter()
                .filter(|a| a.question_id() == AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID)
                .collect();
            let decision = if question.is_some_and(|q| !q.is_secret)
                && answers.len() == 1
                && !answers[0].is_redacted()
            {
                let answer = answers[0];
                let resolution = UserInputResolution {
                    answers: [(
                        answer.question_id().to_owned(),
                        UserInputAnswer {
                            answers: answer.answers().to_vec(),
                        },
                    )]
                    .into_iter()
                    .collect(),
                };
                confirmation_decision(&resolution).ok()
            } else {
                None
            };
            match decision {
                Some(AgentSessionPlanConfirmationDecision::Approve) => {
                    (PlanDecision::Approved, None)
                }
                Some(AgentSessionPlanConfirmationDecision::RequestRevision { feedback }) => (
                    PlanDecision::RevisionRequested,
                    (!feedback.is_empty()).then_some(feedback),
                ),
                None => (PlanDecision::Resolved, None),
            }
        }
        ThreadToolUserInputState::Pending => unreachable!(),
    };
    Ok(Some(PlanCompletion {
        descriptor: PlanDescriptor {
            interaction_id: encode_interaction_key(&item.thread_id, input.interaction_id()),
            document_version: identity.and_then(|value| value.version),
            content_hash: identity.map(|value| value.content_hash.clone()),
            decision,
        },
        document,
        feedback,
    }))
}

pub(super) fn item_descriptor(item: &ExecutionItem) -> Result<ItemDescriptor> {
    if !item.is_terminal() {
        return Err(nonterminal());
    }
    validate_counts(item.state())?;
    match plan_completion(item)? {
        Some(plan) => Ok(ItemDescriptor::Plan(plan.descriptor)),
        None => descriptor(item.state(), &item.thread_id, false),
    }
}

pub(super) fn observation_descriptor(
    state: &ExecutionShape,
    thread_id: &str,
) -> Result<ItemDescriptor> {
    let has_pending_user_input = matches!(
        state,
        ExecutionShape::Tool(tool) if tool.user_input().is_some_and(|input| {
            matches!(input.state(), ThreadToolUserInputState::Pending)
        })
    );
    if state.is_terminal() && !has_pending_user_input {
        return Err(ChatError::Conflict("observation state is terminal".into()).into());
    }
    validate_counts(state)?;
    descriptor(state, thread_id, true)
}

pub(super) fn count(value: usize) -> Result<u32> {
    u32::try_from(value)
        .map_err(|_| ChatError::Overloaded("timeline field count exceeds u32".into()).into())
}

/// 所有带位置的字段都必须能由 wire 的 u32 无损寻址。
/// 同时验证问答关联，避免一个未关联答案在拆分时被静默丢弃。
pub(super) fn validate_counts(state: &ExecutionShape) -> Result<()> {
    match state {
        ExecutionShape::Thinking(thinking) => {
            count(thinking.summary().len())?;
            count(thinking.content().len())?;
        }
        ExecutionShape::Raw(raw) => {
            count(raw.payloads.len())?;
        }
        ExecutionShape::Tool(tool) => {
            if let Some(input) = tool.user_input() {
                count(input.questions().len())?;
                for question in input.questions() {
                    if let Some(options) = &question.options {
                        count(options.len())?;
                    }
                }
                for answer in input.answers() {
                    count(answer.answers().len())?;
                    if !input
                        .questions()
                        .iter()
                        .any(|question| question.id == answer.question_id())
                    {
                        return Err(ChatError::Conflict(
                            "timeline answer has no matching question".into(),
                        )
                        .into());
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn descriptor(
    state: &ExecutionShape,
    thread_id: &str,
    allow_pending_user_input: bool,
) -> Result<ItemDescriptor> {
    Ok(match state {
        ExecutionShape::Text(text) => ItemDescriptor::Text(TextDescriptor {
            channel: text.channel(),
            attachments: text.attachments().to_vec(),
            outcome: content_outcome(text.lifecycle())?,
            model_recovery: text.model_recovery().cloned(),
        }),
        ExecutionShape::Thinking(thinking) => ItemDescriptor::Thinking(ThinkingDescriptor {
            outcome: content_outcome(thinking.lifecycle())?,
        }),
        ExecutionShape::Raw(raw) => ItemDescriptor::Raw(RawDescriptor {
            origin: raw.origin,
            payloads: raw
                .payloads
                .iter()
                .map(|payload| RawPayloadDescriptor {
                    format: payload.format.clone(),
                    version: payload.version,
                })
                .collect(),
            notice: raw.notice.clone(),
            recorded_at: raw.recorded_at,
        }),
        ExecutionShape::Tool(tool) => {
            let invocation = tool.invocation();
            ItemDescriptor::Tool(ToolDescriptor {
                execution: tool.execution().cloned(),
                invocation: ToolInvocation {
                    tool_call_id: invocation.tool_call_id().to_owned(),
                    call_id: invocation.call_id().map(str::to_owned),
                    provider_item_id: invocation.provider_item_id().map(str::to_owned),
                    name: invocation.name().to_owned(),
                    working_directory: invocation.working_directory().map(str::to_owned),
                    task_id: invocation.task_id().map(str::to_owned),
                },
                state: tool_state(tool.state())?,
                user_input: tool
                    .user_input()
                    .map(|input| user_input(input, thread_id, allow_pending_user_input))
                    .transpose()?,
                wait: tool.wait().cloned().map(Box::new),
            })
        }
        ExecutionShape::Agent(value) => ItemDescriptor::Agent(AgentDescriptor {
            identity: value.identity().clone(),
            outcome: match value.state() {
                ThreadAgentState::Queued(v) => AgentOutcome::Queued(*v),
                ThreadAgentState::Running(v) => AgentOutcome::Running(*v),
                ThreadAgentState::Succeeded(v) => AgentOutcome::Succeeded(v.clone()),
                ThreadAgentState::Denied(v) => AgentOutcome::Denied(v.clone()),
                ThreadAgentState::Cancelled(v) => AgentOutcome::Cancelled(v.clone()),
                ThreadAgentState::Failed(v) => AgentOutcome::Failed(v.clone()),
            },
        }),
        ExecutionShape::Turn(value) => ItemDescriptor::Turn(TurnDescriptor {
            input_id: value.input_id().map(str::to_owned),
            outcome: match value.state() {
                TurnState::Queued(v) => TurnOutcome::Queued(v.clone()),
                TurnState::Running(v) => TurnOutcome::Running(v.clone()),
                TurnState::Completed(v) => TurnOutcome::Completed(v.clone()),
                TurnState::Failed(v) => TurnOutcome::Failed(v.clone()),
                TurnState::Cancelled(v) => TurnOutcome::Cancelled(v.clone()),
                TurnState::BudgetLimited(v) => TurnOutcome::BudgetLimited(v.clone()),
            },
        }),
        ExecutionShape::Inference(value) => ItemDescriptor::Inference(InferenceDescriptor {
            inference_id: value.inference_id().to_owned(),
            model: value.model().to_owned(),
            outcome: match value.state() {
                ThreadInferenceState::Running(v) => InferenceOutcome::Running(*v),
                ThreadInferenceState::Completed(v) => InferenceOutcome::Completed(v.clone()),
                ThreadInferenceState::Failed(v) => InferenceOutcome::Failed(v.clone()),
                ThreadInferenceState::Cancelled(v) => InferenceOutcome::Cancelled(v.clone()),
            },
        }),
        ExecutionShape::Skill(value) => ItemDescriptor::Skill(value.clone()),
        ExecutionShape::File(value) => ItemDescriptor::File(value.clone()),
        ExecutionShape::ContextCompaction(value) => {
            ItemDescriptor::ContextCompaction(value.clone())
        }
    })
}

fn tool_state(state: &ThreadToolState) -> Result<ToolState> {
    Ok(match state {
        ThreadToolState::Queued(_) => ToolState::Queued,
        ThreadToolState::Cancelling(v) => ToolState::Cancelling(v.clone()),
        ThreadToolState::Started(_) => ToolState::Started,
        ThreadToolState::Streaming(_) => ToolState::Streaming,
        ThreadToolState::AwaitingApproval(_) => ToolState::AwaitingApproval,
        ThreadToolState::Approved(_) => ToolState::Approved,
        ThreadToolState::Running(v) => ToolState::Running(v.clone()),
        ThreadToolState::Interrupted(value) => ToolState::Interrupted {
            interrupted_at: value.interrupted_at(),
            reason: value.reason().to_owned(),
            output: value.output().map(output),
        },
        ThreadToolState::Succeeded(value) => ToolState::Succeeded {
            completed_at: value.completed_at(),
            output: output(value.output()),
        },
        ThreadToolState::Failed(value) => ToolState::Failed {
            failed_at: value.failed_at(),
            failure: value.failure().clone(),
            output: value.output().map(output),
        },
        ThreadToolState::Denied(value) => ToolState::Denied {
            denied_at: value.denied_at(),
            reason: value.reason().to_owned(),
        },
        ThreadToolState::Cancelled(value) => ToolState::Cancelled {
            cancelled_at: value.cancelled_at(),
            reason: value.reason().to_owned(),
            output: value.output().map(output),
        },
    })
}

fn nonterminal() -> anyhow::Error {
    ChatError::Conflict("cannot publish a nonterminal timeline item".into()).into()
}

fn content_outcome(state: &ThreadContentLifecycle) -> Result<ContentOutcome> {
    Ok(match state {
        ThreadContentLifecycle::Completed(v) => ContentOutcome::Completed(v.clone()),
        ThreadContentLifecycle::Failed(v) => ContentOutcome::Failed(v.clone()),
        ThreadContentLifecycle::Cancelled(v) => ContentOutcome::Cancelled(v.clone()),
        ThreadContentLifecycle::Streaming(v) => ContentOutcome::Streaming(*v),
    })
}

fn output(value: &ThreadToolOutput) -> ToolOutputDescriptor {
    ToolOutputDescriptor {
        attachments: value.attachments().to_vec(),
        exit_code: value.exit_code(),
        forwarded_call_ids: value.forwarded_call_ids().to_vec(),
    }
}

fn user_input(
    input: &ThreadToolUserInput,
    thread_id: &str,
    allow_pending: bool,
) -> Result<UserInputDescriptor> {
    Ok(UserInputDescriptor {
        interaction_id: encode_interaction_key(thread_id, input.interaction_id()),
        questions: input
            .questions()
            .iter()
            .map(|question| {
                Ok(QuestionDescriptor {
                    id: question.id.clone(),
                    is_secret: question.is_secret,
                    option_count: question
                        .options
                        .as_ref()
                        .map(|options| count(options.len()))
                        .transpose()?,
                })
            })
            .collect::<Result<_>>()?,
        state: match input.state() {
            ThreadToolUserInputState::Pending if allow_pending => UserInputState::Pending,
            ThreadToolUserInputState::Pending => return Err(nonterminal()),
            ThreadToolUserInputState::Cancelled => UserInputState::Cancelled,
            ThreadToolUserInputState::Resolved(resolved) => UserInputState::Resolved {
                answers: resolved
                    .answers()
                    .iter()
                    .map(|answer| {
                        // Secret questions redact both the stored answers and their count.
                        let redacted = answer.is_redacted()
                            || input
                                .questions()
                                .iter()
                                .any(|q| q.id == answer.question_id() && q.is_secret);
                        Ok(AnswerDescriptor {
                            question_id: answer.question_id().to_owned(),
                            answer_count: if redacted {
                                0
                            } else {
                                count(answer.answers().len())?
                            },
                            redacted,
                        })
                    })
                    .collect::<Result<_>>()?,
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        InterruptedThreadTool, ResolvedThreadToolUserInput, ThreadPlanDocumentIdentity,
        ThreadToolInvocation, ThreadToolItem, ThreadToolUserInputAnswer, UserQuestion,
    };

    fn plan(state: ThreadToolUserInputState, secret: bool, hash: &str) -> ExecutionItem {
        let question = UserQuestion {
            id: AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID.into(),
            header: "Plan".into(),
            question: "# Original".into(),
            is_secret: secret,
            options: None,
        };
        let input = ThreadToolUserInput::new("interaction".into(), vec![question], state)
            .with_plan_document(ThreadPlanDocumentIdentity {
                version: Some(3),
                content_hash: hash.into(),
            });
        let tool = ThreadToolItem::new(
            ThreadToolInvocation::new("call".into(), TOOL_PLAN_SUBMIT.into(), "{}".into()),
            ThreadToolState::Interrupted(InterruptedThreadTool::new(1, "finished".into(), None)),
        )
        .with_user_input(Some(input));
        ExecutionItem::new(
            "id".into(),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Borrowed("thread"),
                turn_id: std::borrow::Cow::Borrowed("turn"),
                ordinal: 1,
                revision: 1,
                created_at: 1,
                updated_at: 1,
            },
            ExecutionShape::Tool(tool),
        )
    }

    fn resolved(values: &[&str]) -> ThreadToolUserInputState {
        ThreadToolUserInputState::Resolved(ResolvedThreadToolUserInput::new(vec![
            ThreadToolUserInputAnswer::new(
                AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID.into(),
                values.iter().map(|value| (*value).to_owned()).collect(),
            ),
        ]))
    }

    #[test]
    fn plan_facts_use_confirmation_and_checked_identity() {
        let hash = any_agent::context::content_hash(b"# Original");
        let item = plan(resolved(&["Revise", "  fix this  "]), false, &hash);
        let result = plan_completion(&item).unwrap().unwrap();
        assert_eq!(result.document.as_deref(), Some("# Original"));
        assert_eq!(result.feedback.as_deref(), Some("fix this"));
        assert_eq!(result.descriptor.document_version, Some(3));
        assert_eq!(
            result.descriptor.content_hash.as_deref(),
            Some(hash.as_str())
        );
        assert_eq!(result.descriptor.decision, PlanDecision::RevisionRequested);
        let approved = plan_completion(&plan(resolved(&["Approve"]), false, &hash))
            .unwrap()
            .unwrap();
        assert_eq!(approved.descriptor.decision, PlanDecision::Approved);
        assert!(approved.feedback.is_none());
        assert!(matches!(
            item_descriptor(&item).unwrap(),
            ItemDescriptor::Plan(_)
        ));
        assert!(plan_completion(&plan(resolved(&["Approve"]), false, "wrong")).is_err());
    }

    #[test]
    fn plan_does_not_guess_or_disclose_sensitive_answers() {
        let hash = any_agent::context::content_hash(b"# Original");
        let unknown = plan_completion(&plan(resolved(&["Approve", "Revise"]), false, &hash))
            .unwrap()
            .unwrap();
        assert_eq!(unknown.descriptor.decision, PlanDecision::Resolved);
        let secret = plan_completion(&plan(resolved(&["Approve"]), true, &hash))
            .unwrap()
            .unwrap();
        assert_eq!(secret.descriptor.decision, PlanDecision::Resolved);
        assert!(secret.document.is_none());
        assert!(secret.feedback.is_none());
        let cancelled = plan_completion(&plan(ThreadToolUserInputState::Cancelled, false, &hash))
            .unwrap()
            .unwrap();
        assert_eq!(cancelled.descriptor.decision, PlanDecision::Cancelled);
        assert!(plan_completion(&plan(ThreadToolUserInputState::Pending, false, &hash)).is_err());
    }
}
