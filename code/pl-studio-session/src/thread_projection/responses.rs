//! Saved model output projection, without rerunning an adapter or advancing a session.
use super::{ProjectionError, content::text_content};
use crate::{ExecutionItem, ExecutionShape};
use crate::{ThreadContentLifecycle, ThreadTextChannel, ThreadTextItem, ThreadThinkingItem};
use any_agent::{
    context::ContextContent,
    model::{
        AggregateChannel, ModelStepOutput, ObservedItemKind, ObservedPartIdentity, ObservedPartKind,
    },
    thread::{AttemptOutcome, ThreadSnapshot},
};
use pl_model::completion::{
    CompletionPresentationItem, CompletionPresentationItemKind, CompletionPresentationPart,
    CompletionPresentationPartKind,
};
use std::collections::{BTreeMap, BTreeSet};

/// Identity and ordering shared by one model attempt projection.
#[derive(Clone, Copy)]
pub(super) struct AttemptStamp<'a> {
    pub(super) thread_id: &'a str,
    pub(super) attempt: &'a any_agent::thread::journal::AttemptUpdate,
    pub(super) ordinal: u64,
    pub(super) created_at: i64,
    pub(super) revision: u64,
    pub(super) updated_at: i64,
}

/// Terminal streaming identities an attempt actually started.
///
/// Aggregate preview identities are probed even for itemized responses so an earlier preview can
/// be closed without emitting duplicate aggregate content. Provider part identities use the same
/// function as terminal projection and the caller's durable item/reservation fact.
pub fn started_channels(
    attempt: &any_agent::thread::journal::AttemptUpdate,
    known_ids: impl IntoIterator<Item = String>,
    started: impl Fn(&str) -> bool,
) -> BTreeSet<String> {
    let mut channels = BTreeSet::new();
    for kind in ["reasoning", "text"] {
        let id = super::order::response_id(&attempt.attempt_id, kind);
        if started(&id) {
            channels.insert(id);
        }
    }
    let output = match &attempt.outcome {
        AttemptOutcome::Committed(output)
        | AttemptOutcome::Rejected { output, .. }
        | AttemptOutcome::Cancelled { result: Ok(output) } => Some(output),
        _ => None,
    };
    // A malformed receipt is projected as Raw by project_attempt, not as presentation content.
    if let Some(Ok(Some(receipt))) = output.map(pl_model::runtime::model_response_receipt) {
        for id in super::order::presentation_ids(
            &attempt.attempt_id,
            receipt.response.observation.generation,
            &receipt.response.presentation_items,
        ) {
            if started(&id) {
                channels.insert(id);
            }
        }
    }
    let prefix = super::order::presentation_prefix(&attempt.attempt_id);
    let observation_prefix = super::order::observation_prefix(&attempt.attempt_id);
    for id in known_ids {
        if (id.starts_with(&prefix) || id.starts_with(&observation_prefix)) && started(&id) {
            channels.insert(id);
        }
    }
    channels
}

/// Whether a commit's own receipt cannot carry the provider presentation parts it started.
///
/// Only a bounded reception qualifies: a failed, cancelled or interrupted stream stopped before the
/// provider's authoritative item, so the prefix the window already received stays on the identity it
/// was shown on. A normally received response ([`AttemptOutcome::Committed`]) — and a response the
/// workflow rejected after receiving it ([`AttemptOutcome::Rejected`]) — always carries its complete
/// provider parts, so its committed content is never taken from a subscriber's view of a preview.
pub fn keeps_bounded_preview(outcome: &AttemptOutcome) -> bool {
    !matches!(
        outcome,
        AttemptOutcome::Committed(_) | AttemptOutcome::Rejected { .. }
    )
}

/// Closes preview parts absent from a terminal receipt (notably a bounded failure preview).
/// The previous item is required to preserve its channel and partially streamed content.
pub(super) fn finalize_missing_presentation(
    thread_id: &str,
    attempt: &any_agent::thread::journal::AttemptUpdate,
    revision: u64,
    updated_at: i64,
    finalize: &BTreeSet<String>,
    existing: &BTreeMap<String, ExecutionItem>,
    items: &mut Vec<ExecutionItem>,
) -> Result<(), ProjectionError> {
    let lifecycle = match &attempt.outcome {
        AttemptOutcome::Running => return Ok(()),
        AttemptOutcome::Committed(_) => ThreadContentLifecycle::completed(updated_at),
        AttemptOutcome::Rejected { reason, .. } => {
            ThreadContentLifecycle::failed(updated_at, reason.to_string())
        }
        AttemptOutcome::Failed(error) => {
            ThreadContentLifecycle::failed(updated_at, error.to_string())
        }
        AttemptOutcome::Cancelled { result: Ok(_) } => ThreadContentLifecycle::cancelled(
            updated_at,
            "The model returned after cancellation; this output was not committed to context."
                .into(),
        ),
        AttemptOutcome::Cancelled { result: Err(error) } => {
            ThreadContentLifecycle::cancelled(updated_at, error.to_string())
        }
        AttemptOutcome::Interrupted => ThreadContentLifecycle::cancelled(
            updated_at,
            "Execution interrupted before recovery".into(),
        ),
    };
    let prefix = super::order::presentation_prefix(&attempt.attempt_id);
    let emitted = items
        .iter()
        .map(|item| item.id.clone())
        .collect::<BTreeSet<_>>();
    for id in finalize.iter().filter(|id| id.starts_with(&prefix)) {
        if emitted.contains(id) {
            continue;
        }
        let previous = existing.get(id).ok_or_else(|| {
            ProjectionError::History(format!("missing previously started provider item {id}"))
        })?;
        if previous.is_terminal() {
            continue;
        }
        let state = match previous.state() {
            ExecutionShape::Text(text) => ExecutionShape::Text(ThreadTextItem::new(
                text.channel(),
                text.text().to_owned(),
                text.attachments().to_vec(),
                lifecycle.clone(),
            )),
            ExecutionShape::Thinking(thinking) => {
                ExecutionShape::Thinking(ThreadThinkingItem::new(
                    thinking.summary().to_vec(),
                    thinking.content().to_vec(),
                    lifecycle.clone(),
                ))
            }
            _ => {
                return Err(ProjectionError::UnsupportedOutput(
                    "started provider presentation has no content state".into(),
                ));
            }
        };
        items.push(ExecutionItem::new(
            id.clone(),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread_id.into()),
                turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                ordinal: previous.ordinal,
                revision,
                created_at: previous.created_at,
                updated_at,
            },
            state,
        ));
    }
    Ok(())
}

pub(super) fn project_attempt(
    snapshot: &ThreadSnapshot,
    stamp: AttemptStamp<'_>,
    finalize: &BTreeSet<String>,
) -> Result<Vec<ExecutionItem>, ProjectionError> {
    let AttemptStamp {
        thread_id,
        attempt,
        created_at,
        revision,
        updated_at,
        ..
    } = stamp;
    let mut items = vec![inference_item(
        thread_id, attempt, created_at, updated_at, revision,
    )?];
    if let Some(opaque) = project_opaque_attempt(stamp)? {
        items.push(opaque);
        return Ok(items);
    }
    let Some((mut response, lifecycle, channel)) = select_response(snapshot, stamp)? else {
        return Ok(items);
    };
    let user_stopped = snapshot.continuation.as_ref().is_some_and(|point| {
        point.source_turn_id.as_deref() == Some(attempt.turn_id.as_str())
            && point.reason == Some(any_agent::thread::ContinuationReason::UserStop)
    });
    if !user_stopped {
        items.extend(project_recovery(stamp, &mut response)?);
    }
    project_response_channels(stamp, finalize, response, lifecycle, channel, &mut items)?;
    Ok(items)
}

fn project_opaque_attempt(
    stamp: AttemptStamp<'_>,
) -> Result<Option<ExecutionItem>, ProjectionError> {
    let AttemptStamp {
        thread_id,
        attempt,
        ordinal,
        created_at,
        revision,
        updated_at,
    } = stamp;
    let output = match &attempt.outcome {
        AttemptOutcome::Committed(output)
        | AttemptOutcome::Rejected { output, .. }
        | AttemptOutcome::Cancelled { result: Ok(output) } => Some(output),
        AttemptOutcome::Running
        | AttemptOutcome::Interrupted
        | AttemptOutcome::Failed(_)
        | AttemptOutcome::Cancelled { result: Err(_) } => None,
    };
    let decoding_error = attempt
        .request_metadata
        .as_ref()
        .and_then(|payload| pl_model::runtime::model_request_receipt(payload).err())
        .map(|error| error.to_string())
        .or_else(|| {
            output
                .and_then(|output| response_content(output).err())
                .map(|error| error.to_string())
        });
    Ok(if let Some(notice) = decoding_error {
        let mut payloads = attempt
            .request_metadata
            .iter()
            .map(super::raw_payload)
            .collect::<Vec<_>>();
        if let Some(output) = output {
            for content in &output.content {
                payloads.push(match content {
                    ContextContent::Text { text } => crate::ThreadRawPayload {
                        format: "text/plain".into(),
                        version: 1,
                        content: text.to_string(),
                    },
                    ContextContent::Opaque { payload } | ContextContent::Media { payload } => {
                        super::raw_payload(payload)
                    }
                    ContextContent::Resource { reference } => crate::ThreadRawPayload {
                        format: "pl.resource-reference".into(),
                        version: 1,
                        content: serde_json::to_string(reference)?,
                    },
                });
            }
        }
        Some(ExecutionItem::new(
            super::order::response_id(&attempt.attempt_id, "text"),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread_id.into()),
                turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                ordinal,
                revision,
                created_at,
                updated_at,
            },
            ExecutionShape::Raw(crate::ThreadRawItem::stored(payloads, notice, updated_at)),
        ))
    } else {
        None
    })
}

fn select_response(
    snapshot: &ThreadSnapshot,
    stamp: AttemptStamp<'_>,
) -> Result<Option<(ResponseContent, ThreadContentLifecycle, ThreadTextChannel)>, ProjectionError> {
    let AttemptStamp {
        attempt,
        updated_at,
        ..
    } = stamp;
    Ok(Some(match &attempt.outcome {
        AttemptOutcome::Committed(output) => (
            response_content(output)?,
            ThreadContentLifecycle::completed(updated_at),
            if output.tool_calls.is_empty() {
                ThreadTextChannel::Final
            } else {
                ThreadTextChannel::Commentary
            },
        ),
        AttemptOutcome::Rejected { output, reason } => (
            response_content(output)?,
            ThreadContentLifecycle::failed(updated_at, reason.to_string()),
            ThreadTextChannel::Commentary,
        ),
        AttemptOutcome::Cancelled { result: Ok(output) } => (
            response_content(output)?,
            ThreadContentLifecycle::cancelled(
                updated_at,
                "The model returned after cancellation; this output was not committed to context."
                    .into(),
            ),
            ThreadTextChannel::Commentary,
        ),
        AttemptOutcome::Running => {
            let Some(preview) = snapshot
                .model_progress
                .as_ref()
                .filter(|preview| preview.attempt_id == attempt.attempt_id)
            else {
                return Ok(None);
            };
            (
                progress_content(&preview.progress)?,
                ThreadContentLifecycle::streaming(),
                ThreadTextChannel::Commentary,
            )
        }
        // 已经开始的 overlay 由同一身份的终态收束；重启中断没有可恢复的正文。
        AttemptOutcome::Interrupted => (
            ResponseContent::default(),
            ThreadContentLifecycle::cancelled(
                updated_at,
                "Execution interrupted before recovery".into(),
            ),
            ThreadTextChannel::Commentary,
        ),
        AttemptOutcome::Failed(error) => (
            failure_content(error, false)?,
            ThreadContentLifecycle::failed(updated_at, error.to_string()),
            ThreadTextChannel::Commentary,
        ),
        AttemptOutcome::Cancelled { result: Err(error) } => (
            failure_content(error, true)?,
            ThreadContentLifecycle::cancelled(updated_at, error.to_string()),
            ThreadTextChannel::Commentary,
        ),
    }))
}

fn project_response_channels(
    stamp: AttemptStamp<'_>,
    finalize: &BTreeSet<String>,
    response: ResponseContent,
    lifecycle: ThreadContentLifecycle,
    channel: ThreadTextChannel,
    items: &mut Vec<ExecutionItem>,
) -> Result<(), ProjectionError> {
    let AttemptStamp {
        thread_id,
        attempt,
        ordinal,
        created_at,
        revision,
        updated_at,
    } = stamp;
    let text_id =
        super::order::observation_id(&attempt.attempt_id, response.observation.generation, "text");
    let reasoning_id = super::order::observation_id(
        &attempt.attempt_id,
        response.observation.generation,
        "reasoning",
    );
    // 上述终态即使正文为空也要发出，但只对**实际开始过 streaming 的同一 identity channel**
    // 收束；`finalize.contains` 是一次 durable 事实查询的结果，因此 writer 与 live 对同一
    // identity 落相同终态，而从未开始的 channel 不会凭空出现空条目。
    let terminates_live_channels = !matches!(attempt.outcome, AttemptOutcome::Running);
    if !response.presentation_items.is_empty() {
        items.extend(project_presentation_items(
            PresentationStamp {
                thread_id,
                turn_id: &attempt.turn_id,
                attempt_id: &attempt.attempt_id,
                ordinal,
                created_at,
                revision,
                updated_at,
                generation: response.observation.generation,
                lifecycle: &lifecycle,
            },
            &response.presentation_items,
        )?);
        // The legacy preview has only two aggregate identities. When one was already started,
        // finalize it without repeating the provider's aggregate text or reasoning.
        if terminates_live_channels && finalize.contains(&reasoning_id) {
            items.push(ExecutionItem::new(
                reasoning_id.clone(),
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Owned(thread_id.into()),
                    turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                    ordinal,
                    revision,
                    created_at,
                    updated_at,
                },
                ExecutionShape::Thinking(ThreadThinkingItem::new(
                    Vec::new(),
                    Vec::new(),
                    lifecycle.clone(),
                )),
            ));
        }
        if terminates_live_channels && finalize.contains(&text_id) {
            items.push(ExecutionItem::new(
                text_id.clone(),
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Owned(thread_id.into()),
                    turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                    ordinal,
                    revision,
                    created_at,
                    updated_at,
                },
                ExecutionShape::Text(ThreadTextItem::new(
                    ThreadTextChannel::Commentary,
                    String::new(),
                    Vec::new(),
                    lifecycle,
                )),
            ));
        }
        return Ok(());
    }
    // The provider itemized this attempt, so its canonical content is the provider parts — never a
    // second aggregate identity for the same text, and never an empty `reasoning` row that no provider
    // part produced. A bounded reception closes the started identity with the prefix the window
    // already received; a normally received response always carries those parts in its own receipt,
    // so an empty part set here means the authoritative output was lost. Failing closed keeps a
    // partial preview body from being committed as that response's content.
    let mut current_prefix = super::order::presentation_prefix(&attempt.attempt_id);
    if response.observation.generation != 0 {
        current_prefix.push_str(&format!("generation:{}:", response.observation.generation));
    }
    if finalize.iter().any(|id| id.starts_with(&current_prefix)) {
        if keeps_bounded_preview(&attempt.outcome) {
            return Ok(());
        }
        return Err(ProjectionError::UnsupportedOutput(
            "terminal receipt lost its committed provider presentation identity".into(),
        ));
    }
    if let Some(reasoning) = response.reasoning.filter(|text| !text.is_empty()) {
        items.push(ExecutionItem::new(
            reasoning_id.clone(),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread_id.into()),
                turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                ordinal,
                revision,
                created_at,
                updated_at,
            },
            ExecutionShape::Thinking(ThreadThinkingItem::new(
                Vec::new(),
                vec![reasoning],
                lifecycle.clone(),
            )),
        ));
    } else if terminates_live_channels && finalize.contains(&reasoning_id) {
        items.push(ExecutionItem::new(
            reasoning_id.clone(),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread_id.into()),
                turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                ordinal,
                revision,
                created_at,
                updated_at,
            },
            ExecutionShape::Thinking(ThreadThinkingItem::new(
                Vec::new(),
                Vec::new(),
                lifecycle.clone(),
            )),
        ));
    }
    if !response.text.is_empty() {
        items.push(ExecutionItem::new(
            text_id.clone(),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread_id.into()),
                turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                ordinal,
                revision,
                created_at,
                updated_at,
            },
            ExecutionShape::Text(ThreadTextItem::new(
                channel,
                response.text,
                Vec::new(),
                lifecycle,
            )),
        ));
    } else if terminates_live_channels && finalize.contains(&text_id) {
        items.push(ExecutionItem::new(
            text_id,
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread_id.into()),
                turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                ordinal,
                revision,
                created_at,
                updated_at,
            },
            ExecutionShape::Text(ThreadTextItem::new(
                channel,
                String::new(),
                Vec::new(),
                lifecycle,
            )),
        ));
    }
    Ok(())
}

struct PresentationStamp<'a> {
    thread_id: &'a str,
    turn_id: &'a str,
    attempt_id: &'a str,
    ordinal: u64,
    created_at: i64,
    revision: u64,
    updated_at: i64,
    generation: u32,
    lifecycle: &'a ThreadContentLifecycle,
}

/// The reliable member port supplies its own terminal fact; it is not an attempt outcome.
pub(super) fn project_model_member(
    thread_id: &str,
    member: &any_agent::model::ModelCompletedMember,
    revision: u64,
    committed_at: i64,
) -> Result<Vec<ExecutionItem>, ProjectionError> {
    let receipt = pl_model::runtime::model_member_receipt(member)
        .map_err(|error| ProjectionError::UnsupportedOutput(error.to_string()))?;
    let lifecycle = match receipt.state {
        pl_model::runtime::ModelMemberState::Completed => {
            ThreadContentLifecycle::completed(committed_at)
        }
        pl_model::runtime::ModelMemberState::Interrupted => ThreadContentLifecycle::cancelled(
            committed_at,
            "Provider marked this output member as interrupted".into(),
        ),
    };
    project_presentation_items(
        PresentationStamp {
            thread_id,
            turn_id: &member.turn_id,
            attempt_id: &member.attempt_id,
            ordinal: 0,
            created_at: committed_at,
            revision,
            updated_at: committed_at,
            generation: member.generation,
            lifecycle: &lifecycle,
        },
        std::slice::from_ref(&receipt.item),
    )
}

fn project_presentation_items(
    stamp: PresentationStamp<'_>,
    presentation_items: &[CompletionPresentationItem],
) -> Result<Vec<ExecutionItem>, ProjectionError> {
    let PresentationStamp {
        thread_id,
        turn_id,
        attempt_id,
        ordinal,
        created_at,
        revision,
        updated_at,
        generation,
        lifecycle,
    } = stamp;
    let mut projected = Vec::new();
    let mut ids = BTreeSet::new();
    for item in presentation_items {
        for part in item.row_parts() {
            let id = super::order::presentation_id(
                attempt_id,
                generation,
                &item.provider_item_id,
                part.map(super::order::presentation_part),
            );
            if !ids.insert(id.clone()) {
                return Err(ProjectionError::UnsupportedOutput(
                    "duplicate provider presentation identity".into(),
                ));
            }
            let state = match (item.kind, part) {
                (CompletionPresentationItemKind::Text(channel), None)
                | (
                    CompletionPresentationItemKind::Text(channel),
                    Some(CompletionPresentationPart {
                        kind: CompletionPresentationPartKind::OutputText,
                        ..
                    }),
                ) => {
                    let channel = super::observation_parts::text_channel(channel);
                    ExecutionShape::Text(ThreadTextItem::new(
                        channel,
                        part.map_or_else(String::new, |part| part.text.clone()),
                        Vec::new(),
                        lifecycle.clone(),
                    ))
                }
                (
                    CompletionPresentationItemKind::Reasoning,
                    Some(CompletionPresentationPart {
                        kind: CompletionPresentationPartKind::ReasoningText,
                        text,
                        ..
                    }),
                ) => ExecutionShape::Thinking(ThreadThinkingItem::new(
                    Vec::new(),
                    vec![text.clone()],
                    lifecycle.clone(),
                )),
                (
                    CompletionPresentationItemKind::Reasoning,
                    Some(CompletionPresentationPart {
                        kind: CompletionPresentationPartKind::SummaryText,
                        text,
                        ..
                    }),
                ) => ExecutionShape::Thinking(ThreadThinkingItem::new(
                    vec![text.clone()],
                    Vec::new(),
                    lifecycle.clone(),
                )),
                _ => {
                    return Err(ProjectionError::UnsupportedOutput(
                        "provider presentation part does not match its item".into(),
                    ));
                }
            };
            projected.push(ExecutionItem::new(
                id,
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Owned(thread_id.into()),
                    turn_id: std::borrow::Cow::Owned(turn_id.into()),
                    ordinal,
                    revision,
                    created_at,
                    updated_at,
                },
                state,
            ));
        }
    }
    Ok(projected)
}

fn project_recovery(
    stamp: AttemptStamp<'_>,
    response: &mut ResponseContent,
) -> Result<Vec<ExecutionItem>, ProjectionError> {
    let AttemptStamp {
        thread_id,
        attempt,
        ordinal,
        created_at,
        revision,
        updated_at,
    } = stamp;
    let mut items = Vec::new();
    for failed in &response.observation.failed {
        let lifecycle = ThreadContentLifecycle::failed(updated_at, failed.message.to_string());
        for part in &failed.parts {
            if part.is_empty() {
                continue;
            }
            let (id, state) = super::observation_parts::failed_preview(
                &attempt.attempt_id,
                failed.generation,
                part,
                &lifecycle,
            )?;
            items.push(ExecutionItem::new(
                id,
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Owned(thread_id.into()),
                    turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                    ordinal,
                    revision,
                    created_at,
                    updated_at,
                },
                state,
            ));
        }
    }
    let mut notices = recovery_notices(
        &attempt.attempt_id,
        &response.observation,
        response.exhausted_budget,
    );
    if let Some(notice) = response.cancelled_failure.take() {
        let id = super::order::response_id(&attempt.attempt_id, "recovery:result");
        // Retry decisions remain attached to the original retry rows. The result row always
        // carries the terminal receipt, including cancellation during a later save.
        notices.retain(|(existing, _, _)| existing != &id);
        notices.push((id, "模型请求恢复已取消，本轮已停止。".to_owned(), notice));
    }
    for (id, message, notice) in notices {
        items.push(ExecutionItem::new(
            id,
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread_id.into()),
                turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
                ordinal,
                revision,
                created_at,
                updated_at,
            },
            ExecutionShape::Text(
                ThreadTextItem::new(
                    ThreadTextChannel::Commentary,
                    message,
                    Vec::new(),
                    ThreadContentLifecycle::completed(updated_at),
                )
                .with_model_recovery(Some(notice)),
            ),
        ));
    }
    Ok(items)
}

/// The same provider-neutral facts drive live commentary and durable final projection.
pub(super) fn recovery_notices(
    attempt_id: &str,
    observation: &any_agent::model::ModelObservation,
    exhausted_budget: Option<(u32, u32)>,
) -> Vec<(String, String, crate::ModelRecoveryNotice)> {
    use any_agent::model::ModelRecoveryPhase;
    let Some(status) = observation.recovery.as_ref() else {
        return Vec::new();
    };
    // The accepted retry decision carries the policy ceiling, not necessarily the
    // cap actually exhausted (e.g. one replay after a response timeout).
    let notice = |decision: Option<&pl_model::runtime::ModelRecoveryDecision>, retry, phase| {
        let max_retries = match (phase, exhausted_budget) {
            // Keep the decision's count and ceiling together across transport
            // switches. An equal count is also guaranteed for the terminal result.
            (ModelRecoveryPhase::Exhausted, Some((count, limit))) if retry == count => limit,
            _ => decision.map_or(status.max_retries, |decision| decision.max_retries),
        };
        crate::ModelRecoveryNotice {
            failure_kind: decision.map(|decision| decision.failure_kind),
            reason: decision.map(|decision| decision.recovery),
            retry_count: retry,
            max_retries,
            effective_wait_millis: decision.map(|decision| decision.effective_wait_millis),
            phase,
            failure: decision
                .and_then(|decision| decision.provider_failure.as_ref())
                .map(super::turns::provider_failure),
        }
    };
    let mut last_decision = None;
    let mut notices = Vec::new();
    for (index, failed) in observation.failed.iter().enumerate() {
        let ordinal = index + 1;
        let decision = failed
            .recovery
            .as_ref()
            .and_then(|payload| pl_model::runtime::model_recovery_decision(payload).ok());
        let retry = decision.as_ref().map_or_else(
            || u32::try_from(ordinal).unwrap_or(u32::MAX),
            |decision| decision.retry,
        );
        // The stream counts the whole invocation; a transport can restart its decision count.
        // Only the newest append carries the current phase, regardless of its local retry number.
        let latest = ordinal == observation.failed.len();
        let phase = if latest {
            status.phase
        } else {
            ModelRecoveryPhase::Retrying
        };
        notices.push((
            super::order::response_id(attempt_id, &format!("recovery:retry:{ordinal}")),
            failed.message.to_string(),
            notice(decision.as_ref(), retry, phase),
        ));
        if latest {
            last_decision = decision;
        }
    }
    let decision = last_decision.as_ref();
    let message = match status.phase {
        ModelRecoveryPhase::Repairing
        | ModelRecoveryPhase::Waiting
        | ModelRecoveryPhase::Retrying => None,
        ModelRecoveryPhase::Recovered => Some("模型请求已恢复，继续执行。".to_owned()),
        ModelRecoveryPhase::Exhausted => Some(format!(
            "模型请求已用尽 {} 次重试，本轮已停止。",
            exhausted_budget.map_or_else(
                || decision.map_or(status.max_retries, |decision| decision.max_retries),
                |(_, limit)| limit,
            )
        )),
        ModelRecoveryPhase::Failed => Some("模型请求恢复未完成，本轮已停止。".to_owned()),
        ModelRecoveryPhase::Cancelled => Some("模型请求恢复已取消，本轮已停止。".to_owned()),
    };
    if let Some(message) = message {
        // A retry row keeps the decision count. The independent result prefers the receipt.
        let retry = match (status.phase, exhausted_budget) {
            (ModelRecoveryPhase::Exhausted, Some((count, _))) => count,
            _ => decision.map_or(status.retry, |decision| decision.retry),
        };
        notices.push((
            super::order::response_id(attempt_id, "recovery:result"),
            message,
            notice(decision, retry, status.phase),
        ));
    }
    notices
}

fn inference_item(
    thread_id: &str,
    attempt: &any_agent::thread::journal::AttemptUpdate,
    created_at: i64,
    updated_at: i64,
    revision: u64,
) -> Result<ExecutionItem, ProjectionError> {
    use crate::{ThreadInferenceItem, ThreadInferenceState as State};
    let model = attempt
        .request_metadata
        .as_ref()
        .and_then(|payload| pl_model::runtime::model_request_receipt(payload).ok())
        .map_or_else(String::new, |receipt| receipt.binding.model_id);
    let state = match &attempt.outcome {
        AttemptOutcome::Running => State::Running(crate::RunningThreadInference),
        AttemptOutcome::Committed(output) => {
            let usage = &output.usage;
            State::Completed(crate::CompletedThreadInference::new(
                updated_at,
                crate::TokenUsageSnapshot {
                    prompt_tokens: usage.input_tokens.unwrap_or(0),
                    completion_tokens: usage.output_tokens.unwrap_or(0),
                    cached_prompt_tokens: usage.cache_read_tokens.unwrap_or(0),
                    cache_write_tokens: usage.cache_write_tokens.unwrap_or(0),
                    cache_miss_tokens: usage
                        .input_tokens
                        .zip(usage.cache_read_tokens)
                        .map_or(0, |(input, cached)| input.saturating_sub(cached)),
                    reasoning_tokens: usage.reasoning_tokens.unwrap_or(0),
                    inference_count: 1,
                    total_tokens: usage
                        .input_tokens
                        .zip(usage.output_tokens)
                        .and_then(|(a, b)| a.checked_add(b))
                        .unwrap_or(0),
                },
            ))
        }
        AttemptOutcome::Failed(error) => State::Failed(crate::FailedThreadInference::new(
            updated_at,
            error.to_string(),
        )),
        AttemptOutcome::Rejected { reason, .. } => State::Failed(
            crate::FailedThreadInference::new(updated_at, reason.to_string()),
        ),
        AttemptOutcome::Cancelled { .. } => State::Cancelled(crate::CancelledThreadInference::new(
            updated_at,
            "Model execution cancelled".into(),
        )),
        AttemptOutcome::Interrupted => State::Cancelled(crate::CancelledThreadInference::new(
            updated_at,
            "Execution interrupted before recovery".into(),
        )),
    };
    Ok(ExecutionItem::new(
        super::order::response_id(&attempt.attempt_id, "inference"),
        crate::ItemStamp {
            thread_id: std::borrow::Cow::Owned(thread_id.into()),
            turn_id: std::borrow::Cow::Owned(attempt.turn_id.clone()),
            ordinal: 0,
            revision,
            created_at,
            updated_at,
        },
        ExecutionShape::Inference(ThreadInferenceItem::new(
            attempt.attempt_id.clone(),
            model,
            state,
        )),
    ))
}

#[derive(Default)]
struct ResponseContent {
    text: String,
    reasoning: Option<String>,
    presentation_items: Vec<CompletionPresentationItem>,
    observation: any_agent::model::ModelObservation,
    exhausted_budget: Option<(u32, u32)>,
    cancelled_failure: Option<crate::ModelRecoveryNotice>,
}

fn failure_content(
    error: &any_agent::model::ModelError,
    cancelled: bool,
) -> Result<ResponseContent, ProjectionError> {
    let receipt = error
        .details
        .as_ref()
        .is_some_and(|details| details.format() == "pl.model.failure")
        .then(|| pl_model::runtime::model_failure_receipt(error))
        .transpose()?
        .flatten();
    let mut content = match receipt
        .as_ref()
        .and_then(|receipt| receipt.partial_progress.as_ref())
    {
        Some(progress) => progress_content(progress)?,
        None => ResponseContent::default(),
    };
    if let Some(receipt) = receipt {
        if receipt.recovery_stop
            == Some(pl_model::runtime::ModelRecoveryStopReason::BudgetExhausted)
        {
            content.exhausted_budget = receipt.retry_count.zip(receipt.max_retries);
        }
        // `report.retry` is recorded as `Some(0)` as soon as the first transport attempt starts,
        // so a clean cancellation before any failure (such as steer preemption) still carries
        // `retry_count = Some(0)`. Only emit a recovery-cancelled notice when recovery actually
        // started or recorded a recovery error.
        let had_recovery = content.observation.recovery.is_some()
            || !content.observation.failed.is_empty()
            || receipt.retry_count.is_some_and(|retry| retry > 0)
            || receipt.recovery_error.is_some();
        if cancelled
            && had_recovery
            && let (Some(retry_count), Some(max_retries)) =
                (receipt.retry_count, receipt.max_retries)
        {
            let failure = receipt.provider_failure.as_ref().map(|provider| {
                let mut failure = super::turns::provider_failure(provider);
                failure.recovery = Some(crate::ModelRecoveryInfo {
                    retry_count: Some(retry_count),
                    max_retries: Some(max_retries),
                    effective_wait_millis: None,
                    reason: None,
                    stop_reason: receipt.recovery_stop,
                    error: receipt.recovery_error,
                });
                failure
            });
            content.cancelled_failure = Some(crate::ModelRecoveryNotice {
                failure_kind: receipt
                    .provider_failure
                    .as_ref()
                    .map(|provider| provider.kind),
                reason: None,
                retry_count,
                max_retries,
                effective_wait_millis: None,
                phase: any_agent::model::ModelRecoveryPhase::Cancelled,
                failure,
            });
        }
        if !receipt.presentation_items.is_empty() {
            content.presentation_items = receipt.presentation_items;
        }
    }
    Ok(content)
}

/// Projects the live observation of one attempt, without re-decoding a producer payload.
///
/// An aggregate observation is the preview of a whole channel before the adapter itemizes the
/// response; provider observations regroup by their stable item identity. This is a read of the
/// observation snapshot, so it materializes text only where this projection needs it.
fn progress_content(
    progress: &any_agent::model::ModelProgress,
) -> Result<ResponseContent, ProjectionError> {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut items: Vec<CompletionPresentationItem> = Vec::new();
    for part in progress.parts() {
        let identity = match part.identity() {
            ObservedPartIdentity::Aggregate { channel } => {
                match channel {
                    AggregateChannel::Text => text.push_str(&part.text()),
                    AggregateChannel::Reasoning => reasoning.push_str(&part.text()),
                }
                continue;
            }
            ObservedPartIdentity::Provider(identity) => identity,
        };
        let kind = match identity.item_kind {
            ObservedItemKind::Text(channel) => CompletionPresentationItemKind::Text(channel),
            ObservedItemKind::Reasoning => CompletionPresentationItemKind::Reasoning,
        };
        let part_kind = match identity.part {
            ObservedPartKind::OutputText => CompletionPresentationPartKind::OutputText,
            ObservedPartKind::ReasoningText => CompletionPresentationPartKind::ReasoningText,
            ObservedPartKind::SummaryText => CompletionPresentationPartKind::SummaryText,
        };
        if super::observation_parts::classify(part.identity()).is_none() {
            return Err(ProjectionError::UnsupportedOutput(
                "provider presentation part does not match its item".into(),
            ));
        }
        let observed_part = CompletionPresentationPart {
            content_index: identity.content_index,
            provider_part_id: None,
            kind: part_kind,
            text: part.text(),
        };
        let item_id: &str = identity.item_id.as_ref();
        // The output index can arrive after streaming starts, so only the provider item id groups
        // parts; a late index completes the item instead of starting a second one.
        match items
            .iter_mut()
            .find(|item| item.provider_item_id == item_id)
        {
            Some(item) => {
                item.output_index = item.output_index.or(identity.output_index);
                item.parts.push(observed_part);
            }
            None => items.push(CompletionPresentationItem {
                provider_item_id: item_id.to_owned(),
                output_index: identity.output_index,
                kind,
                parts: vec![observed_part],
            }),
        }
    }
    Ok(ResponseContent {
        text,
        reasoning: (!reasoning.is_empty()).then_some(reasoning),
        presentation_items: items,
        observation: progress.observation().clone(),
        exhausted_budget: None,
        cancelled_failure: None,
    })
}

fn response_content(output: &ModelStepOutput) -> Result<ResponseContent, ProjectionError> {
    let receipt = pl_model::runtime::model_response_receipt(output)?;
    for content in &output.content {
        match content {
            ContextContent::Text { .. } => {}
            ContextContent::Opaque { payload }
                if receipt.is_some() && payload.format() == "pl.model.assistant" => {}
            ContextContent::Opaque { payload } | ContextContent::Media { payload } => {
                return Err(ProjectionError::UnsupportedOutput(format!(
                    "{} version {}",
                    payload.format(),
                    payload.version()
                )));
            }
            ContextContent::Resource { reference } => {
                return Err(ProjectionError::UnsupportedOutput(format!(
                    "resource {}",
                    reference.id()
                )));
            }
        }
    }
    let (reasoning, presentation_items, observation) = receipt.map_or_else(
        || (None, Vec::new(), Default::default()),
        |receipt| {
            (
                receipt.response.reasoning_content,
                receipt.response.presentation_items,
                receipt.response.observation,
            )
        },
    );
    Ok(ResponseContent {
        text: text_content(&output.content),
        reasoning,
        presentation_items,
        observation,
        exhausted_budget: None,
        cancelled_failure: None,
    })
}

#[cfg(test)]
mod presentation_tests {
    use super::*;

    #[test]
    fn reasoning_without_parts_has_no_row_but_indexed_parts_keep_their_identity()
    -> anyhow::Result<()> {
        let mut item = CompletionPresentationItem {
            provider_item_id: "private".into(),
            output_index: Some(0),
            kind: CompletionPresentationItemKind::Reasoning,
            parts: vec![],
        };
        let hidden = item.clone();
        item.provider_item_id = "public".into();
        item.output_index = Some(1);
        item.parts.push(CompletionPresentationPart {
            content_index: 2,
            provider_part_id: None,
            kind: CompletionPresentationPartKind::SummaryText,
            text: "summary".into(),
        });
        item.parts.push(CompletionPresentationPart {
            content_index: 0,
            provider_part_id: None,
            kind: CompletionPresentationPartKind::ReasoningText,
            text: String::new(),
        });
        let message = CompletionPresentationItem {
            provider_item_id: "message".into(),
            output_index: Some(2),
            kind: CompletionPresentationItemKind::Text(any_agent::model::ModelTextChannel::Final),
            parts: vec![],
        };
        let items = [hidden, item, message];
        let rows = project_presentation_items(
            PresentationStamp {
                thread_id: "thread",
                turn_id: "turn",
                attempt_id: "attempt",
                ordinal: 1,
                created_at: 1,
                revision: 1,
                updated_at: 2,
                generation: 1,
                lifecycle: &ThreadContentLifecycle::completed(2),
            },
            &items,
        )?;
        assert_eq!(rows.len(), 3);
        assert!(
            matches!(rows[0].state(), ExecutionShape::Thinking(t) if t.summary() == ["summary"])
        );
        assert!(matches!(rows[1].state(), ExecutionShape::Thinking(t) if t.content() == [""]));
        assert!(matches!(rows[2].state(), ExecutionShape::Text(t) if t.text().is_empty()));
        let ids = crate::thread_projection::order::presentation_ids("attempt", 1, &items);
        assert!(ids.eq(rows.iter().map(|row| row.id.clone())));
        Ok(())
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use any_agent::context::OpaquePayload;
    use any_agent::model::{ModelRecoveryPhase, ModelStreamSender};
    use pl_model::runtime::ModelRecoveryDecision;
    use pl_protocol::{
        ProviderFailure, ProviderFailureKind, ProviderFailureStage, ProviderRecovery,
        RetryDisposition,
    };

    #[test]
    fn attachment_recovery_after_first_inference_preserves_the_original_diagnosis()
    -> anyhow::Result<()> {
        let progress = ModelStreamSender::detached(4096);
        reject_upload(&progress, 1, "upload service busy")?;
        progress.start_recovery_send();
        assert_eq!(progress.latest().observation().generation, 0);
        progress.finish_recovery(ModelRecoveryPhase::Recovered);

        let notices = recovery_notices("a", progress.latest().observation(), None);
        assert_eq!(notices.len(), 2);
        assert_eq!(notices[0].1, "upload service busy");
        assert_eq!(notices[1].1, "模型请求已恢复，继续执行。");
        let original = notices[0]
            .2
            .failure
            .as_ref()
            .expect("original provider diagnosis");
        assert_eq!(original.code.as_deref(), Some("server_error"));
        assert_eq!(original.error_type.as_deref(), Some("upload_error"));
        assert_eq!(original.http_status, Some(503));
        assert_eq!(original.request_id.as_deref(), Some("upload-1"));
        assert_eq!(original.stage, Some(ProviderFailureStage::Attachment));
        assert_eq!(original.message, "upload service busy");
        assert_eq!(original.retry.retry_after_ms(), Some(1200));
        assert_eq!(notices[1].2.phase, ModelRecoveryPhase::Recovered);
        assert_eq!(notices[1].2.failure.as_ref(), Some(original));
        Ok(())
    }

    #[test]
    fn only_latest_preparation_failure_tracks_waiting_and_cancelled_phases() -> anyhow::Result<()> {
        let progress = ModelStreamSender::detached(4096);
        reject_upload(&progress, 1, "first upload failed")?;
        reject_upload(&progress, 2, "second upload failed")?;
        assert_eq!(progress.latest().observation().generation, 0);
        let waiting = recovery_notices("a", progress.latest().observation(), None);
        assert_eq!(waiting.len(), 2);
        assert_eq!(waiting[0].0, "model:1:a:recovery:retry:1");
        assert_eq!(waiting[1].0, "model:1:a:recovery:retry:2");
        assert_eq!(waiting[0].1, "first upload failed");
        assert_eq!(waiting[1].1, "second upload failed");
        assert_eq!(waiting[0].2.phase, ModelRecoveryPhase::Retrying);
        assert_eq!(waiting[1].2.phase, ModelRecoveryPhase::Waiting);

        progress.finish_recovery(ModelRecoveryPhase::Cancelled);
        let cancelled = recovery_notices("a", progress.latest().observation(), None);
        assert_eq!(cancelled.len(), 3);
        assert_eq!(cancelled[0], waiting[0]);
        assert_eq!(cancelled[1].0, waiting[1].0);
        assert_eq!(cancelled[1].1, waiting[1].1);
        assert_eq!(cancelled[1].2.phase, ModelRecoveryPhase::Cancelled);
        assert_eq!(cancelled[2].2.phase, ModelRecoveryPhase::Cancelled);
        let failure = cancelled[2]
            .2
            .failure
            .as_ref()
            .expect("cancelled wait diagnosis");
        assert_eq!(failure.request_id.as_deref(), Some("upload-2"));
        assert_eq!(cancelled[1].2.failure.as_ref(), Some(failure));
        Ok(())
    }

    #[test]
    fn clean_initial_cancellation_emits_no_recovery_notice() -> anyhow::Result<()> {
        let error = cancelled_error_with_receipt(Some(0), Some(5), None, None, None)?;
        let content = failure_content(&error, true)?;
        assert!(content.cancelled_failure.is_none());
        assert!(content.observation.recovery.is_none());
        assert!(content.observation.failed.is_empty());
        Ok(())
    }

    #[test]
    fn cancellation_during_active_recovery_retains_cancelled_notice() -> anyhow::Result<()> {
        let progress = ModelStreamSender::detached(4096);
        reject_upload(&progress, 1, "upload service busy")?;
        progress.finish_recovery(ModelRecoveryPhase::Cancelled);
        let provider_failure = ProviderFailure::new(
            ProviderFailureKind::ServiceBusy,
            "upload service busy",
            RetryDisposition::Retryable {
                retry_after_ms: Some(1200),
            },
        );
        let error = cancelled_error_with_receipt(
            Some(0),
            Some(5),
            Some(progress.latest()),
            Some(provider_failure),
            None,
        )?;
        let content = failure_content(&error, true)?;
        let notice = content
            .cancelled_failure
            .expect("active recovery cancellation should retain its notice");
        assert_eq!(notice.phase, ModelRecoveryPhase::Cancelled);
        assert_eq!(notice.retry_count, 0);
        assert_eq!(notice.max_retries, 5);
        assert_eq!(notice.failure_kind, Some(ProviderFailureKind::ServiceBusy));
        Ok(())
    }

    #[test]
    fn exhausted_notices_use_final_receipt_budget_without_rekeying_retry() -> anyhow::Result<()> {
        // A single failed observation has ordinal 1 even if its decision counted to 3.
        for decision_retry in [1, 3] {
            let progress = ModelStreamSender::detached(4096);
            reject_upload(&progress, decision_retry, "first request failed")?;
            progress.finish_recovery(ModelRecoveryPhase::Exhausted);
            let attempt = exhausted_attempt(&progress, "stream timeout")?;
            let items = project_attempt(
                &ThreadSnapshot::default(),
                AttemptStamp {
                    thread_id: "thread-1",
                    attempt: &attempt,
                    ordinal: 1,
                    created_at: 1,
                    revision: 2,
                    updated_at: 2,
                },
                &BTreeSet::new(),
            )?;
            let retry_id = "model:5:att-1:recovery:retry:1";
            let result_id = "model:5:att-1:recovery:result";
            let decision_limit = if decision_retry == 1 { 1 } else { 5 };
            for (id, count, limit, message) in [
                (
                    retry_id,
                    decision_retry,
                    decision_limit,
                    "first request failed",
                ),
                (result_id, 1, 1, "模型请求已用尽 1 次重试，本轮已停止。"),
            ] {
                let item = items.iter().find(|item| item.id == id).expect("notice ID");
                let ExecutionShape::Text(text) = item.state() else {
                    panic!("expected recovery text");
                };
                let notice = text.model_recovery().expect("typed recovery");
                assert_eq!(notice.phase, ModelRecoveryPhase::Exhausted);
                assert_eq!(notice.retry_count, count);
                assert_eq!(notice.max_retries, limit);
                assert_eq!(text.text(), message);
            }
        }
        Ok(())
    }

    #[test]
    fn exhausted_observation_stays_exhausted_before_receipt() -> anyhow::Result<()> {
        let progress = ModelStreamSender::detached(4096);
        reject_upload(&progress, 1, "first request failed")?;
        progress.finish_recovery(ModelRecoveryPhase::Exhausted);
        let notices = recovery_notices("a", progress.latest().observation(), None);
        assert_eq!(notices.len(), 2);
        assert!(
            notices
                .iter()
                .all(|(_, _, notice)| notice.phase == ModelRecoveryPhase::Exhausted)
        );
        Ok(())
    }

    #[tokio::test]
    async fn transport_switch_keeps_same_numbered_recovery_rows_in_cold_history()
    -> anyhow::Result<()> {
        use crate::history::{
            HistoryEventKind, HistoryLimits, HistoryStore, decode_event_envelope,
        };
        use crate::timeline::{TimelineDataLayer, TimelinePatch};

        // The minimal collision and the sequence from the affected session.
        for ws_decisions in [1, 6] {
            let progress = ModelStreamSender::detached(4096);
            for retry in 1..=ws_decisions {
                stage_transport_failure(&progress, retry, retry, retry == ws_decisions)?;
                progress.start_recovery_send();
            }
            let prefix = recovery_notices("att-1", progress.latest().observation(), None);
            stage_transport_failure(&progress, ws_decisions + 1, 1, false)?;
            let waiting = recovery_notices("att-1", progress.latest().observation(), None);
            progress.start_recovery_send();
            progress.finish_recovery(ModelRecoveryPhase::Exhausted);
            let exhausted = recovery_notices("att-1", progress.latest().observation(), None);

            let dir = tempfile::tempdir()?;
            let path = dir.path().join("history.sqlite");
            let limits = HistoryLimits::default();
            let store = HistoryStore::open(&path, "thread-1", limits).await?;
            let prepared = project_transport_failure(&progress, ws_decisions, store.database_id())?;
            let events = &prepared.history.history_events;
            // On the unfixed projection, this atomic write fails with duplicate event_id.
            let seqs = store.accept_batch(events).await?;
            assert_eq!(store.accept_batch(events).await?, seqs);
            store.close().await?;
            let reader =
                HistoryStore::open_reader(&path, "thread-1", HistoryLimits::default()).await?;
            let records = reader
                .committed_events_after(0, *seqs.last().unwrap(), events.len())
                .await?;
            let rows = records
                .iter()
                .filter(|record| record.kind == HistoryEventKind::TextCompleted)
                .map(|record| {
                    let notice = decode_event_envelope(record)?
                        .meta
                        .model_recovery
                        .expect("typed recovery");
                    Ok((record, notice))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            let http_index = ws_decisions as usize;
            assert_eq!(rows.len(), http_index + 2);
            assert_eq!(waiting.len(), http_index + 1);
            assert_eq!(waiting[..http_index], prefix);

            for (index, (record, notice)) in rows[..=http_index].iter().enumerate() {
                let ordinal = index + 1;
                let id = format!("model:5:att-1:recovery:retry:{ordinal}");
                assert_eq!(record.event_id, id);
                assert_eq!(record.entity_id.as_deref(), Some(id.as_str()));
                assert_eq!(waiting[index].0, id);
                assert_eq!(exhausted[index].0, id);
                let budget_and_phase = if index == http_index {
                    (1, 1, ModelRecoveryPhase::Exhausted)
                } else {
                    (ordinal as u32, 5, ModelRecoveryPhase::Retrying)
                };
                assert_eq!(
                    (notice.retry_count, notice.max_retries, notice.phase),
                    budget_and_phase
                );
            }
            let ws = rows[0].1.failure.as_ref().expect("WS diagnosis");
            assert_eq!(ws.message, "WS handshake timeout");
            let (http_record, http) = &rows[http_index];
            let waiting_http = &waiting[http_index].2;
            assert_eq!(waiting_http.phase, ModelRecoveryPhase::Waiting);
            assert_eq!(waiting_http.retry_count, 1);
            assert_eq!(http.failure, waiting_http.failure);
            let failure = http.failure.as_ref().expect("HTTP diagnosis");
            assert_eq!(failure.message, "HTTP connect timeout");
            assert_eq!(failure.stage, Some(ProviderFailureStage::Request));
            let (result_record, result) = &rows[http_index + 1];
            assert_eq!(result_record.event_id, "model:5:att-1:recovery:result");
            assert_eq!(result.phase, ModelRecoveryPhase::Exhausted);
            assert_eq!((result.retry_count, result.max_retries), (1, 1));
            assert_eq!(result.failure, http.failure);
            assert_eq!(exhausted[http_index + 1].2.retry_count, 1);

            let TimelinePatch::Reset { items, .. } = TimelineDataLayer::new()
                .load_initial_page(&reader, 64)
                .await?
            else {
                panic!("expected cold timeline Reset");
            };
            assert_eq!(
                items.iter().any(|item| item.seq() == rows[0].0.seq),
                ws_decisions != 1
            );
            assert!(items.iter().any(|item| item.seq() == http_record.seq));
            assert!(items.iter().any(|item| item.seq() == result_record.seq));
            reader.close().await;
        }
        Ok(())
    }

    fn stage_transport_failure(
        progress: &ModelStreamSender,
        total: u32,
        retry: u32,
        switch: bool,
    ) -> anyhow::Result<()> {
        use any_agent::model::ModelRecoveryMeta;

        let http = retry < total;
        let (transport, message, stage) = if http {
            (
                "http",
                "HTTP connect timeout",
                ProviderFailureStage::Request,
            )
        } else {
            (
                "ws",
                "WS handshake timeout",
                ProviderFailureStage::Handshake,
            )
        };
        let mut failure = ProviderFailure::new(
            ProviderFailureKind::Transport,
            message,
            RetryDisposition::Retryable {
                retry_after_ms: None,
            },
        )
        .at_stage(stage);
        failure.context.request_id = Some(format!("{transport}-{retry}"));
        let decision = ModelRecoveryDecision {
            failure_kind: failure.kind,
            recovery: if switch {
                ProviderRecovery::HttpFallback
            } else {
                ProviderRecovery::None
            },
            retry,
            max_retries: 5,
            effective_wait_millis: 0,
            provider_failure: Some(failure),
        };
        let payload = OpaquePayload::new(
            "pl.model.recovery-decision",
            1,
            serde_json::to_string(&decision)?,
        )?;
        let phase = if switch {
            ModelRecoveryPhase::Repairing
        } else {
            ModelRecoveryPhase::Waiting
        };
        progress.stage_recovery_with_meta(
            if switch || http { 11 } else { 5 },
            total,
            message.into(),
            Some(payload),
            phase,
            ModelRecoveryMeta {
                transport: Some(transport.into()),
                fallback_transport: switch.then(|| "http".into()),
                ..Default::default()
            },
        )?;
        Ok(())
    }

    fn project_transport_failure(
        progress: &ModelStreamSender,
        ws_decisions: u32,
        database_id: &str,
    ) -> anyhow::Result<std::sync::Arc<crate::thread_projection::PreparedEffect>> {
        use ModelConnectionEventKind::{Disconnected, Reconnected};
        use any_agent::model::{ModelConnectionEvent, ModelConnectionEventKind};
        use any_agent::thread::{ThreadEffectBatch, current::RuntimeEpoch};
        let disconnected = ModelConnectionEvent {
            turn_id: "turn-1".into(),
            attempt_id: "att-1".into(),
            generation: 0,
            incident_id: 1,
            kind: Disconnected,
            transport: "ws".into(),
            fallback_transport: None,
            retry: 1,
            max_retries: 5,
            recoverable: true,
            reason_kind: None,
            reason: None,
            duration_ms: None,
        };
        // Only the minimal case has an earlier reconnect, which proves nothing about HTTP.
        let second = if ws_decisions == 1 {
            ModelConnectionEvent {
                kind: Reconnected,
                ..disconnected.clone()
            }
        } else {
            ModelConnectionEvent {
                generation: ws_decisions + 1,
                fallback_transport: Some("http".into()),
                max_retries: 1,
                recoverable: false,
                ..disconnected.clone()
            }
        };
        let effect = ThreadEffectBatch {
            thread_id: "thread-1".into(),
            sequence: 1,
            committed_at: 2,
            attempt: Some(exhausted_attempt(progress, "HTTP connect timeout")?),
            model_connection_events: [disconnected, second].into(),
            ..Default::default()
        };
        let thread = crate::Thread::placeholder("thread-1");
        let mut projection = crate::thread_projection::LiveProjection::new();
        projection.bind_execution(RuntimeEpoch::new(), database_id.to_owned())?;
        Ok(projection.prepare_committed((&thread).into(), &effect, &ThreadSnapshot::default())?)
    }

    fn exhausted_attempt(
        progress: &ModelStreamSender,
        message: &str,
    ) -> anyhow::Result<any_agent::thread::journal::AttemptUpdate> {
        use any_agent::model::ModelFailureKind;
        use any_agent::thread::journal::AttemptUpdate;
        use pl_model::runtime::{ModelRecoveryStopReason, model_failure_receipt};

        let mut error =
            cancelled_error_with_receipt(Some(1), Some(1), Some(progress.latest()), None, None)?;
        let mut receipt = model_failure_receipt(&error)?.expect("test receipt");
        receipt.recovery_stop = Some(ModelRecoveryStopReason::BudgetExhausted);
        receipt.message = message.into();
        error.kind = ModelFailureKind::Unavailable;
        error.details = Some(Box::new(OpaquePayload::new(
            "pl.model.failure",
            8,
            serde_json::to_string(&receipt)?,
        )?));
        Ok(AttemptUpdate {
            request_metadata: None,
            usage_binding: None,
            tool_projection: None,
            turn_id: "turn-1".into(),
            attempt_id: "att-1".into(),
            retry_of: None,
            input_revision: 0,
            tools: Default::default(),
            outcome: AttemptOutcome::Failed(error.into()),
            input_estimate: None,
        })
    }

    fn reject_upload(
        progress: &ModelStreamSender,
        retry: u32,
        message: &str,
    ) -> anyhow::Result<()> {
        let mut failure = ProviderFailure::new(
            ProviderFailureKind::ServiceBusy,
            message,
            RetryDisposition::Retryable {
                retry_after_ms: Some(1200),
            },
        )
        .at_stage(ProviderFailureStage::Attachment);
        failure.code = Some("server_error".into());
        failure.error_type = Some("upload_error".into());
        failure.http_status = Some(503);
        failure.context.request_id = Some(format!("upload-{retry}"));
        let decision = ModelRecoveryDecision {
            failure_kind: failure.kind,
            recovery: ProviderRecovery::None,
            retry,
            max_retries: 5,
            effective_wait_millis: 1200,
            provider_failure: Some(failure),
        };
        let payload = OpaquePayload::new(
            "pl.model.recovery-decision",
            1,
            serde_json::to_string(&decision)?,
        )?;
        progress.stage_preparation_recovery(
            5,
            retry,
            message.into(),
            Some(payload),
            ModelRecoveryPhase::Waiting,
        )?;
        Ok(())
    }

    fn cancelled_error_with_receipt(
        retry_count: Option<u32>,
        max_retries: Option<u32>,
        partial_progress: Option<any_agent::model::ModelProgress>,
        provider_failure: Option<ProviderFailure>,
        recovery_error: Option<String>,
    ) -> anyhow::Result<any_agent::model::ModelError> {
        let receipt = pl_model::runtime::ModelFailureReceipt {
            legacy_accounting: None,
            settlements: Vec::new(),
            recovery_stop: Some(pl_model::runtime::ModelRecoveryStopReason::Cancelled),
            recovery_error,
            retry_count,
            max_retries,
            timing: None,
            provider_failure,
            message: "cancelled".into(),
            binding: pl_model::runtime::ModelCallBinding {
                account_id: "acct".into(),
                model_id: "fixture-model".into(),
                protocol: pl_model::protocol::ProtocolId::from_static("openai"),
                wire_api: pl_model::protocol::WireApi::Responses,
                isolation: "test".into(),
                purpose: "turn".into(),
                context_window: None,
                max_context_window: None,
                auto_compact_limit: None,
            },
            accounting: Default::default(),
            model_observation: None,
            presentation_items: Vec::new(),
            partial_progress,
        };
        let payload = OpaquePayload::new("pl.model.failure", 8, serde_json::to_string(&receipt)?)?;
        Ok(any_agent::model::ModelError {
            context_recovery: None,
            kind: any_agent::model::ModelFailureKind::Cancelled,
            details: Some(Box::new(payload)),
            usage: Default::default(),
            source: None,
        })
    }
}
