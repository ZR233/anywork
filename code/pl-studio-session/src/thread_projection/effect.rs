//! Incremental durable history projection from one core effect and its matching current state.

use crate::{ExecutionItem, ExecutionShape};
use std::collections::{BTreeMap, BTreeSet};

use crate::ThreadTurnItem;
use any_agent::thread::{AttemptOutcome, ThreadEffectBatch, ThreadSnapshot, input::InputChange};

use super::{ProjectionError, order};

/// Timeline items one committed effect contributes, plus the identities it references but cannot
/// materialize from the state that effect carried.
///
/// Both the durable writer and the live projection resolve identities in two passes: enumerate the
/// ids an effect touches, read their durable items and reservations, then project with that phase. A
/// consuming commit publishes a checkpoint that still holds the input and prunes the resident body
/// immediately afterwards, while every later effect of the same Turn — including its terminal one —
/// keeps referencing that input id. The body is therefore legitimately absent although the input
/// item is already durable, so enumeration must not fail: the identity is reported here and the
/// durable pass decides from the durable item itself whether the fact is complete.
pub struct EffectProjection {
    pub items: Vec<ExecutionItem>,
    /// Pruned inputs without either a visible item or a proven hidden identity.
    pub unresolved_inputs: BTreeSet<String>,
    /// Calls whose producing attempt was pruned; the original invocation belongs to history.
    pub unresolved_calls: BTreeSet<String>,
}

impl EffectProjection {
    /// Rejects a projection whose pruned input identities have no durable item.
    ///
    /// Such a body is gone from the state that carried the effect and from the durable fact source,
    /// so it can never be materialized later. The durable writer reports this as a real persistence
    /// error instead of committing a timeline with a hole and leaving a stale running Turn behind.
    pub fn ensure_complete(&self) -> Result<(), ProjectionError> {
        if !self.unresolved_inputs.is_empty() {
            return Err(ProjectionError::MissingDurableInput(
                self.unresolved_inputs
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(","),
            ));
        }
        if !self.unresolved_calls.is_empty() {
            return Err(ProjectionError::MissingDurableToolCall(
                self.unresolved_calls
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(","),
            ));
        }
        Ok(())
    }
}

pub fn project_effect_items(
    thread: super::ProjectionSubject<'_>,
    state: &ThreadSnapshot,
    effect: &ThreadEffectBatch,
    existing: &BTreeMap<String, ExecutionItem>,
    reserved: &BTreeMap<String, u64>,
    hidden_inputs: &BTreeSet<String>,
) -> Result<EffectProjection, ProjectionError> {
    if let Some(id) = hidden_inputs.iter().find(|id| existing.contains_key(*id)) {
        return Err(ProjectionError::ContradictoryHiddenInput(id.clone()));
    }
    let mut items = Vec::new();
    let mut input_ids = BTreeSet::new();
    let mut changed_inputs = BTreeSet::new();
    let mut call_ids = BTreeSet::new();
    let mut turn_ids = BTreeSet::new();
    let mut unresolved_calls = BTreeSet::new();
    let user_inputs = effect
        .interactions
        .iter()
        .filter_map(|record| super::user_input::project_user_input(thread.id, record).transpose())
        .collect::<Result<Vec<_>, _>>()?;

    for change in effect.inputs.iter() {
        let id = match change {
            InputChange::Accepted(record) => record.input.id.as_str(),
            InputChange::Transition { id, .. } => id.as_str(),
        };
        input_ids.insert(id);
        // The effect itself changes this input, so its own committed checkpoint must still carry the
        // body: a missing record here is an invariant violation, not a pruned identity.
        changed_inputs.insert(id);
    }
    if let Some(turn) = &effect.turn {
        turn_ids.insert(turn.turn_id.as_str());
        if let Some(input_id) = &turn.input_id {
            input_ids.insert(input_id);
        }
    }
    let mut unresolved_inputs = BTreeSet::new();
    for id in input_ids {
        let Some(input) = state.inputs.iter().find(|record| record.input.id == id) else {
            if changed_inputs.contains(id) {
                return Err(ProjectionError::MissingInput(id.into()));
            }
            // A hidden input deliberately has no timeline item. Its committed identity carries
            // that disposition; unknown or visible identities still require the durable item.
            if !existing.contains_key(id) && !hidden_inputs.contains(id) {
                unresolved_inputs.insert(id.to_string());
            }
            continue;
        };
        let (ordinal, created_at) = stamp(existing, reserved, id, effect.committed_at);
        if let Some(item) = super::inputs::project_input(
            thread.id,
            input,
            ordinal,
            created_at,
            effect.sequence,
            effect.committed_at,
        )? {
            items.push(item);
            if changed_inputs.contains(id) {
                let mut skills = super::inputs::project_user_skills(
                    thread.id,
                    input,
                    effect.sequence,
                    effect.committed_at,
                )?;
                canonicalize(&mut skills, existing, reserved, effect.committed_at);
                items.extend(skills);
            }
        }
    }

    if thread.parent_thread_id.is_some() {
        let consumed_turn = effect
            .attempt
            .as_ref()
            .filter(|_| effect.consumed_messages.is_some())
            .map(|attempt| attempt.turn_id.as_str());
        for record in state.inbox.iter().filter(|record| {
            thread.matches_parent_message(&record.message)
                && (effect
                    .inbox
                    .iter()
                    .any(|changed| changed.message.id == record.message.id)
                    || effect
                        .consumed_messages
                        .is_some_and(|through| record.sequence <= through))
        }) {
            let id = order::message_id(&record.message.id);
            let (ordinal, created_at) = stamp(existing, reserved, &id, effect.committed_at);
            let turn_id = existing
                .get(&id)
                .map(|item| item.turn_id.clone())
                .filter(|turn| !turn.is_empty())
                .or_else(|| consumed_turn.map(str::to_owned))
                .unwrap_or_default();
            let state = super::parent_message_shape(
                &record.message.payload,
                created_at,
                "Unsupported saved parent message encoding",
            );
            items.push(ExecutionItem::new(
                id,
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Owned(thread.id.to_owned()),
                    turn_id: std::borrow::Cow::Owned(turn_id),
                    ordinal,
                    revision: effect.sequence,
                    created_at,
                    updated_at: effect.committed_at,
                },
                state,
            ));
        }
    }

    for member in effect.model_members.iter() {
        let mut projected = super::responses::project_model_member(
            thread.id,
            member,
            effect.sequence,
            effect.committed_at,
        )?;
        canonicalize(&mut projected, existing, reserved, effect.committed_at);
        items.extend(projected);
    }

    if let Some(attempt) = &effect.attempt {
        turn_ids.insert(attempt.turn_id.as_str());
        let current = attempt;
        let inference_id = order::response_id(&attempt.attempt_id, "inference");
        let (ordinal, created_at) = stamp(existing, reserved, &inference_id, effect.committed_at);
        // 收束集合来自同一份 durable 事实：已存在的 item 或已预留的 identity。writer 与 live 都
        // 传同一张 existing/reserved，因此同一 item 的终态一致，未开始的 channel 不会凭空出现。
        let finalize = super::responses::started_channels(
            current,
            existing.keys().chain(reserved.keys()).cloned(),
            |id| existing.contains_key(id) || reserved.contains_key(id),
        );
        let mut projected = super::responses::project_attempt(
            state,
            super::responses::AttemptStamp {
                thread_id: thread.id,
                attempt: current,
                ordinal,
                created_at,
                revision: effect.sequence,
                updated_at: effect.committed_at,
            },
            &finalize,
        )?;
        super::responses::finalize_missing_presentation(
            thread.id,
            current,
            effect.sequence,
            effect.committed_at,
            &finalize,
            existing,
            &mut projected,
        )?;
        canonicalize(&mut projected, existing, reserved, effect.committed_at);
        items.extend(projected);
        if let AttemptOutcome::Committed(output) = &attempt.outcome {
            for call in &output.tool_calls {
                call_ids.insert(call.call_id.as_str());
            }
        }
    }
    for task in effect.tasks.iter() {
        call_ids.insert(task.call_id.as_str());
        turn_ids.insert(task.turn_id.as_str());
    }
    for permission in effect.permissions.iter() {
        call_ids.insert(permission.call_id.as_str());
    }
    // An interaction can be the only change after a cold reopen. Its invocation still belongs to
    // Current even when there is no task/delivery in this effect and no History terminal original.
    for user_input in &user_inputs {
        let call_id =
            any_agent::tool::opaque::interaction_tool_call_id(user_input.interaction_id())
                .ok_or_else(|| {
                    ProjectionError::UserInput(format!(
                        "user-input interaction `{}` names no tool call",
                        user_input.interaction_id()
                    ))
                })?;
        if !existing
            .get(&order::tool_id(call_id))
            .is_some_and(|item| item.tool().is_some())
        {
            call_ids.insert(call_id);
        }
    }
    for delivery in effect.deliveries.iter() {
        call_ids.insert(delivery.call_id.as_str());
    }
    // A repair can refresh resource metadata on a resident terminal item. Placement alone and a
    // cached TaskRecord cannot supply that item's original result. In that case only the prepared
    // resource fact is written, under the original call identity.
    for repair in effect.delivery_repairs.iter() {
        if existing
            .get(&order::tool_id(&repair.call_id))
            .and_then(ExecutionItem::tool)
            .is_some_and(|tool| tool.terminal_output().is_some())
        {
            call_ids.insert(repair.call_id.as_str());
        }
    }

    for call_id in call_ids {
        let repaired: Vec<any_agent::context::ResourceReference> = effect
            .delivery_repairs
            .iter()
            .filter(|repair| repair.call_id == call_id)
            .map(|repair| repair.reference.clone())
            .collect();
        // Tasks retain their original invocation for foreground and nested calls alike.
        // The context and Task may describe the same call; they must agree exactly.
        let task = effect
            .tasks
            .iter()
            .chain(state.tasks.values())
            .chain(state.terminal_tasks.iter())
            .find(|task| task.call_id == call_id);
        let task_call = match task {
            Some(task)
                if task
                    .parent_call_id
                    .as_ref()
                    .is_none_or(|parent| !parent.is_empty()) =>
            {
                match &task.invocation {
                    Some(call) if call.call_id == task.call_id && call.tool_id == task.tool_id => {
                        Some((task.turn_id.as_str(), call))
                    }
                    None if task.parent_call_id.is_none() => None,
                    _ => return Err(ProjectionError::DuplicateCall(call_id.into())),
                }
            }
            Some(_) => return Err(ProjectionError::DuplicateCall(call_id.into())),
            None => None,
        };
        let context_call = state
            .context
            .records
            .call_rank(call_id)
            .and_then(|(pos, ordinal)| {
                let record = &state.context.records[pos];
                record
                    .turn_id
                    .as_deref()
                    .map(|turn| (turn, &record.tool_calls[ordinal]))
            });
        if let (Some(context), Some(task)) = (context_call, task_call)
            && context != task
        {
            return Err(ProjectionError::DuplicateCall(call_id.into()));
        }
        let saved_call = context_call.or(task_call);
        let tool_id = order::tool_id(call_id);
        // A repair lands after its result was committed, so the delivery that carried the original
        // projection has already left resident state and cannot describe the terminal result here.
        // The already-projected terminal item is the authority for everything but the repaired
        // references, so the supplement keeps its text, outcome, order and identity untouched.
        let repaired_target = (!repaired.is_empty())
            .then(|| existing.get(&tool_id))
            .flatten()
            .filter(|saved| {
                matches!(saved.state(), ExecutionShape::Tool(tool) if tool.terminal_output().is_some())
            });
        let (turn_id, mut projected) = if let Some(saved) = repaired_target {
            (
                saved.turn_id.as_str(),
                super::tools::project_repaired_tool_call(
                    thread.id,
                    saved,
                    &repaired,
                    effect.committed_at,
                )?,
            )
        } else if let Some((turn_id, call)) = saved_call {
            let (ordinal, created_at) = stamp(existing, reserved, &tool_id, effect.committed_at);
            (
                turn_id,
                super::tools::project_tool_call(
                    state,
                    call,
                    crate::ItemStamp {
                        thread_id: std::borrow::Cow::Borrowed(thread.id),
                        turn_id: std::borrow::Cow::Borrowed(turn_id),
                        ordinal,
                        created_at,
                        revision: effect.sequence,
                        updated_at: effect.committed_at,
                    },
                    existing
                        .get(&tool_id)
                        .and_then(ExecutionItem::tool)
                        .and_then(|tool| tool.execution()),
                )?,
            )
        } else if let Some(saved) = existing.get(&tool_id).filter(|item| item.tool().is_some()) {
            (
                saved.turn_id.as_str(),
                super::tools::project_saved_tool_call(
                    thread.id,
                    state,
                    saved,
                    effect.sequence,
                    effect.committed_at,
                )?,
            )
        } else {
            unresolved_calls.insert(tool_id);
            continue;
        };
        turn_ids.insert(turn_id);
        canonicalize(&mut projected, existing, reserved, effect.committed_at);
        items.extend(projected);
        if let Some(delivery) = effect
            .deliveries
            .iter()
            .find(|delivery| delivery.call_id == call_id)
            && let Some(mut completion) = super::completions::project_completion(
                thread.id,
                turn_id,
                delivery,
                effect.sequence,
                effect.committed_at,
            )
        {
            canonicalize(
                std::slice::from_mut(&mut completion),
                existing,
                reserved,
                effect.committed_at,
            );
            items.push(completion);
        }
    }

    // 一次工具调用在问答之后仍会继续执行（提问 pending → resolved → 结果交付），而调用本身的重新投影
    // 只从调用事实重建状态：问答属于 interaction 事实，不能被工具状态转移抹掉。已提交正文里的问答在
    // 这里原地保留，随后的交互投影才覆盖成本次 effect 的权威版本。
    preserve_user_input(&mut items, existing);
    preserve_wait(&mut items, existing);
    // 问答与计划确认是同一个 canonical interaction 的派生投影，落在发起它的那次工具调用自己的条目上
    // （提问工具或 plan_submit），不建立第二条持久化记录。交互身份给出它所属的 call，条目因此保留
    // ID、ordinal 与创建时间，只更新问答正文；同一次 effect 里刚投影的条目优先，其次是已提交的
    // durable 正文。
    for user_input in user_inputs {
        let Some(call_id) =
            any_agent::tool::opaque::interaction_tool_call_id(user_input.interaction_id())
        else {
            return Err(ProjectionError::UserInput(format!(
                "user-input interaction `{}` names no tool call",
                user_input.interaction_id()
            )));
        };
        let tool_id = order::tool_id(call_id);
        if let Some(item) = items.iter_mut().find(|item| item.id == tool_id) {
            super::user_input::attach(item, user_input)?;
            continue;
        }
        // 只有真正带工具正文的已提交条目才能承载问答。原始调用只剩历史、或本投影手里只有放置
        // 元数据占位时，都报告该 identity，让调用方补读 durable 正文后再投影一次：绝不静默丢掉
        // 一份权威问答，也绝不凭相邻行或占位正文伪造一条回答。
        let Some(saved) = existing.get(&tool_id).filter(|item| item.tool().is_some()) else {
            unresolved_calls.insert(tool_id);
            continue;
        };
        let mut item = saved.clone();
        item.revision = effect.sequence;
        item.updated_at = effect.committed_at;
        super::user_input::attach(&mut item, user_input)?;
        items.push(item);
    }

    for event in effect.context_compactions.iter() {
        if let any_agent::thread::ContextCompactionEvent::Finished { operation_id, .. } = event {
            let item_id = order::compaction_id(operation_id);
            let (ordinal, created_at) = stamp(existing, reserved, &item_id, effect.committed_at);
            items.push(ExecutionItem::new(
                item_id,
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Owned(thread.id.to_owned()),
                    turn_id: std::borrow::Cow::Owned(String::new()),
                    ordinal,
                    revision: effect.sequence,
                    created_at,
                    updated_at: effect.committed_at,
                },
                ExecutionShape::ContextCompaction(crate::ThreadContextCompactionItem::new(
                    None,
                    None,
                    effect.committed_at,
                )),
            ));
        }
    }

    for turn_id in turn_ids {
        // Current may already have retired a finished Turn. Its reliable effect is the
        // original transition, independent of the resident Current retention window.
        let Some(record) = effect
            .turn
            .as_ref()
            .filter(|record| record.turn_id == turn_id)
            .or_else(|| state.turns.iter().find(|record| record.turn_id == turn_id))
        else {
            continue;
        };
        let id = order::turn_id(turn_id);
        let (ordinal, created_at) = stamp(existing, reserved, &id, effect.committed_at);
        // A background result can reference an already-terminal Turn in the
        // checkpoint. Re-observing that Turn is not a new terminal transition:
        // compare its business state with the frozen terminal's original clock.
        // Actual state/input/usage changes still produce a changed candidate.
        let terminal_stamp = existing.get(&id).filter(|item| {
            matches!(item.state(), ExecutionShape::Turn(_))
                && item.is_terminal()
                && record.state != any_agent::thread::TurnState::Running
        });
        let turn = super::turns::project_turn(
            thread.id,
            state,
            record,
            created_at,
            terminal_stamp.map_or(effect.committed_at, |item| item.updated_at),
            terminal_stamp.map_or(effect.sequence, |item| item.revision),
        )?;
        items.push(ExecutionItem::new(
            id,
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread.id.to_owned()),
                turn_id: std::borrow::Cow::Owned(turn.id.clone()),
                ordinal,
                revision: turn.revision,
                created_at,
                updated_at: turn.updated_at,
            },
            ExecutionShape::Turn(ThreadTurnItem::new(turn.state).with_input_id(turn.input_id)),
        ));
    }

    // Preserve the reliable effect's receipt order here. The live execution
    // owner assigns/sorts execution ordinals separately after freezing drafts.
    // Zero denotes a candidate whose placement is not committed yet. The Runtime
    // assigns every such identity together with its final stamp in one funded
    // index batch, before recording, publishing or handing any item to storage.
    Ok(EffectProjection {
        items,
        unresolved_inputs,
        unresolved_calls,
    })
}

/// Keeps one call's committed Q&A history on the item that re-projects the same call.
///
/// A call re-projected from its execution facts (a fresh attempt record, a delivery, a repaired
/// output) is rebuilt from the call, not from the interaction, so the committed Q&A body has to be
/// carried over here. The interaction projection of the same effect then supersedes it in place.
fn preserve_user_input(items: &mut [ExecutionItem], existing: &BTreeMap<String, ExecutionItem>) {
    for item in items {
        if item.tool().is_none_or(|tool| tool.user_input().is_some()) {
            continue;
        }
        let Some(previous) = existing.get(&item.id).and_then(|saved| saved.tool()) else {
            continue;
        };
        let Some(user_input) = previous.user_input().cloned() else {
            continue;
        };
        let Some(tool) = item.tool() else {
            continue;
        };
        let state = ExecutionShape::Tool(
            tool.clone()
                .with_user_input(Some(user_input))
                .with_wait(tool.wait().cloned()),
        );
        *item = item.clone().with_state(state);
    }
}

/// Keeps one call's committed wait presentation when a later projection rebuilds the same call.
fn preserve_wait(items: &mut [ExecutionItem], existing: &BTreeMap<String, ExecutionItem>) {
    for item in items {
        if item.tool().is_none_or(|tool| tool.wait().is_some()) {
            continue;
        }
        let Some(previous) = existing.get(&item.id).and_then(|saved| saved.tool()) else {
            continue;
        };
        let Some(wait) = previous.wait().cloned() else {
            continue;
        };
        let Some(tool) = item.tool() else {
            continue;
        };
        if tool.state().is_terminal() {
            continue;
        }
        let state = ExecutionShape::Tool(
            tool.clone()
                .with_user_input(tool.user_input().cloned())
                .with_wait(Some(wait)),
        );
        *item = item.clone().with_state(state);
    }
}

/// Ordinal phase of one identity: the committed item, an in-memory Session assignment, or zero
/// while building an unpublished candidate. The Runtime's metadata commit replaces zero.
fn stamp(
    existing: &BTreeMap<String, ExecutionItem>,
    reserved: &BTreeMap<String, u64>,
    id: &str,
    fallback: i64,
) -> (u64, i64) {
    if let Some(item) = existing.get(id) {
        return (item.ordinal, item.created_at);
    }
    (reserved.get(id).copied().unwrap_or(0), fallback)
}

fn canonicalize(
    items: &mut [ExecutionItem],
    existing: &BTreeMap<String, ExecutionItem>,
    reserved: &BTreeMap<String, u64>,
    fallback: i64,
) {
    for item in items {
        let (ordinal, created_at) = stamp(existing, reserved, &item.id, fallback);
        item.ordinal = ordinal;
        item.created_at = created_at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_report_keeps_its_original_turn_and_full_saved_body() -> anyhow::Result<()> {
        use any_agent::{
            context::{ContextContent, OpaquePayload},
            model::ModelToolCall,
            thread::{
                ToolDelivery, ToolDeliveryTarget, ToolOutcome,
                task::{LifetimeOwner, TaskKind, TaskRecord, TaskStatus},
            },
            tool::{ToolControl, ToolOutput},
        };
        use pl_agent_tool::{ToolData, ToolResult};
        use serde_json::json;

        let message = "完整报告\n\n原始空白和证据\n\n";
        for (tool_id, outcome, status, expected_report) in [
            (
                pl_tool::finish_turn::TOOL_SUBMIT_REPORT,
                ToolOutcome::Succeeded,
                TaskStatus::Succeeded,
                true,
            ),
            // Saved historical identity is read-only; it is not an execution alias.
            (
                "finish_turn",
                ToolOutcome::Succeeded,
                TaskStatus::Succeeded,
                true,
            ),
            (
                pl_tool::finish_turn::TOOL_SUBMIT_REPORT,
                ToolOutcome::Cancelled,
                TaskStatus::Cancelled,
                false,
            ),
            (
                "ordinary_tool",
                ToolOutcome::Succeeded,
                TaskStatus::Succeeded,
                false,
            ),
        ] {
            let saved = pl_tool::finish_turn::SavedFinishTurn {
                message: message.into(),
                review: Some(pl_tool::finish_turn::ReviewResult {
                    disposition: pl_tool::finish_turn::ReviewDisposition::Approved,
                    summary: "检查通过".into(),
                    reviewed_version: "42c5ebef3".into(),
                }),
                feedback_message: Some("host-bound reviewer feedback".into()),
            };
            let delivery = ToolDelivery {
                target: ToolDeliveryTarget::Nested {
                    parent_call_id: "program-call".into(),
                },
                call_id: "report-call".into(),
                tool_id: tool_id.into(),
                output: ToolOutput::new(ToolResult::new(
                    ToolData::Value(json!("accepted")),
                    vec![ContextContent::Text {
                        text: "short receipt".into(),
                    }],
                ))
                .with_details(json!({"finishTurn": saved})),
                delivered_context: vec![],
                outcome,
                cancellation_cause: None,
            };
            assert_eq!(delivery.output.control(), ToolControl::Continue);
            let task = TaskRecord {
                id: "task:report-call".into(),
                kind: TaskKind::Tool,
                lifetime_owner: LifetimeOwner::Program("task:program-call".into()),
                origin_program_id: Some("task:program-call".into()),
                process_domain: None,
                wake_interval: None,
                started_at_ms: Some(16_000),
                finished_at_ms: Some(17_000),
                parent_call_id: Some("program-call".into()),
                invocation: Some(ModelToolCall {
                    call_id: "report-call".into(),
                    tool_id: tool_id.into(),
                    arguments: OpaquePayload::new(
                        "application/json",
                        1,
                        json!({"message": message}).to_string(),
                    )?,
                    presentation_contract: None,
                    rejection: None,
                }),
                call_id: "report-call".into(),
                tool_id: tool_id.into(),
                turn_id: "original-turn".into(),
                revision: 2,
                status,
                cancel_requested: false,
                external_epoch: None,
                acknowledgement: None,
                started_sequence: Some(3),
            };
            let state = ThreadSnapshot {
                tasks: [(task.id.clone(), task.clone())].into(),
                deliveries: vec![delivery.clone()].into(),
                ..Default::default()
            };
            let effect = ThreadEffectBatch {
                sequence: 7,
                committed_at: 17,
                tasks: vec![task].into(),
                deliveries: vec![delivery.clone()].into(),
                ..Default::default()
            };
            // Neither the creator Program nor its model context remains resident.
            let thread = crate::Thread::placeholder("report-thread");
            let projected = project_effect_items(
                (&thread).into(),
                &state,
                &effect,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeSet::new(),
            )?;
            projected.ensure_complete()?;
            let finals: Vec<_> = projected
                .items
                .iter()
                .filter(|item| {
                    item.text()
                        .is_some_and(|text| text.channel() == crate::ThreadTextChannel::Final)
                })
                .collect();
            assert_eq!(finals.len(), usize::from(expected_report), "{tool_id}");
            if expected_report {
                assert_eq!(finals[0].turn_id, "original-turn");
                assert_eq!(finals[0].text().unwrap().text(), message);
                let report = super::super::completions::committed_finish(&delivery).unwrap();
                assert_eq!(
                    report.feedback_message.as_deref(),
                    Some("host-bound reviewer feedback")
                );
                assert_eq!(report.review.unwrap().reviewed_version, "42c5ebef3");
            } else {
                assert!(super::super::completions::committed_finish(&delivery).is_none());
            }
        }
        Ok(())
    }

    #[test]
    fn terminal_effect_remains_history_when_current_no_longer_retains_the_turn()
    -> anyhow::Result<()> {
        use any_agent::thread::{TurnOutcome, TurnRecord, TurnState};
        for terminal in [
            TurnState::Finished(TurnOutcome::WaitingInteraction),
            TurnState::Finished(TurnOutcome::StepLimit),
            TurnState::Cancelled,
        ] {
            let thread = crate::Thread::placeholder("retired-current-turn");
            let state = ThreadSnapshot::default();
            assert!(state.turns.is_empty());
            let effect = ThreadEffectBatch {
                sequence: 7,
                committed_at: 17,
                turn: Some(TurnRecord {
                    turn_id: "original-turn".into(),
                    input_id: None,
                    state: terminal,
                    model_steps: 1,
                    elapsed_ms: Some(23),
                }),
                ..Default::default()
            };
            let projected = project_effect_items(
                (&thread).into(),
                &state,
                &effect,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeSet::new(),
            )?;
            projected.ensure_complete()?;
            let item = projected
                .items
                .first()
                .expect("the reliable transition must remain queryable");
            assert_eq!(projected.items.len(), 1);
            assert_eq!(item.turn_id, "original-turn");
            assert_eq!(item.updated_at, 17);
            let ExecutionShape::Turn(turn) = item.state() else {
                panic!("typed Turn detail")
            };
            assert!(turn.state().is_terminal());
        }
        Ok(())
    }
}
