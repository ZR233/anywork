//! Model identity conversion at the explicit Current recovery/import boundaries.
use any_agent::{
    context::{ContextContent, ContextSource, OpaquePayload},
    model::ModelToolCall,
    thread::{
        ToolDeliveryTarget,
        current::{SavedModelPhase, ThreadCurrent},
        extensions::ExtensionMutation,
    },
    tool::opaque::{interaction_tool_call_id, tool_interaction_id},
};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, sync::Arc};

/// The current Plan codec stays with its producer. This upgrade invokes it only for the
/// affected saved interaction IDs.
pub struct PlanMigration {
    pub extension: &'static str,
    pub payload_format: &'static str,
    pub confirmation_format: &'static str,
    pub upgrade: fn(&OpaquePayload) -> Result<Option<OpaquePayload>>,
}

struct CallMove {
    old: ModelToolCall,
    current: String,
    turn: Option<String>,
}

/// Prepare one saved model Current without publishing any partial conversion.
pub fn prepare(
    current: &mut ThreadCurrent,
    plan: &PlanMigration,
    prepared_error: fn(u32, pl_model::runtime::migration::ModelError) -> anyhow::Error,
) -> Result<()> {
    // Build one staged Current; none of the caller's source can change on a failed conversion.
    let mut next = current.clone();
    let mut moves = BTreeMap::new();
    let mut records = next.state.context.records.to_vec();
    for record in &mut records {
        // The model's contextual upgrader owns binding validation and call IDs.
        // Its v5 bridge reads current accounting, so first normalize only the
        // historical money at the Studio checkpoint boundary.
        crate::billing::normalize_v5_assistant_accounting(record)
            .with_context(|| format!("normalize saved billing {}", record.id))?;
        let original = record.tool_calls.clone();
        let changed = pl_model::runtime::migration::upgrade_saved_assistant_record(record)
            .with_context(|| format!("migrate saved model output {}", record.id))?;
        for old in original {
            if let Some(id) = changed.get(&old.call_id) {
                let key = old.call_id.clone();
                ensure!(
                    moves
                        .insert(
                            key,
                            CallMove {
                                old,
                                current: id.clone(),
                                turn: record.turn_id.clone(),
                            }
                        )
                        .is_none(),
                    "ambiguous saved tool call identity"
                );
            }
        }
        for content in &mut record.content {
            if let ContextContent::Opaque { payload } = content
                && payload.format() == "pl.model.compaction"
                && let Some(upgraded) = pl_model::runtime::migration::migrate_payload(payload)?
            {
                *payload = upgraded;
            }
        }
    }
    if let Some(call) = next.model_call.as_mut() {
        if let Some(payload) = call.prepared_parameters.as_mut() {
            let migrated = pl_model::runtime::migration::migrate_payload(payload)
                .map_err(|source| prepared_error(payload.version(), source))?;
            if let Some(upgraded) = migrated {
                *payload = upgraded;
            }
        }
        if let SavedModelPhase::Streaming { stream } = &mut call.phase {
            ensure!(
                stream.format() == pl_model::completion::MODEL_STREAM_CURRENT_FORMAT,
                "unsupported saved model stream format: {}",
                stream.format(),
            );
            if let Some(upgraded) = pl_model::runtime::migration::migrate_payload(stream)
                .context("migrate saved model stream observation")?
            {
                *stream = upgraded;
            }
        }
    }
    if !moves.is_empty() {
        for record in &mut records {
            if let ContextSource::ToolResult { call_id, tool_id } = &mut record.source
                && let Some(binding) = moves.get(call_id)
            {
                ensure!(
                    binding.old.tool_id == *tool_id
                        && compatible_turn(binding, record.turn_id.as_deref()),
                    "saved tool result conflicts with its assistant call"
                );
                call_id.clone_from(&binding.current);
            }
        }

        relocate_calls(&mut next, &moves, plan)?;
    }
    next.state.context.records = records.into();
    next.validate(&current.thread_id)?;
    *current = next;
    Ok(())
}

fn relocate_calls(
    current: &mut ThreadCurrent,
    moves: &BTreeMap<String, CallMove>,
    plan: &PlanMigration,
) -> Result<()> {
    let state = &mut current.state;
    for task in state.tasks.values_mut() {
        if let Some(binding) = moves.get(&task.call_id) {
            ensure!(
                task.tool_id == binding.old.tool_id
                    && compatible_turn(binding, Some(&task.turn_id)),
                "saved task conflicts with its assistant call"
            );
            if let Some(invocation) = task.invocation.as_mut() {
                ensure!(
                    *invocation == binding.old,
                    "saved task invocation conflicts with its assistant call"
                );
                invocation.call_id.clone_from(&binding.current);
            }
            // The old task ID still owns its original messages, permission and archive body.
            task.call_id.clone_from(&binding.current);
        }
        if let Some(parent) = task.parent_call_id.as_mut() {
            replace_call(parent, moves);
        }
    }
    for delivery in Arc::make_mut(&mut state.deliveries) {
        if let Some(binding) = moves.get(&delivery.call_id) {
            ensure!(
                delivery.tool_id == binding.old.tool_id,
                "saved delivery conflicts with its assistant call"
            );
            delivery.call_id.clone_from(&binding.current);
        }
        if let ToolDeliveryTarget::Nested { parent_call_id } = &mut delivery.target {
            replace_call(parent_call_id, moves);
        }
    }
    // Cold path: rebuild the immutable inbox version once, and only a remapped reference leaves
    // the record it replaced. A failed conversion keeps the original version untouched.
    let inbox = state.inbox.try_map_records(|record| {
        let message = &record.message;
        if message.payload.format() != "pl.core.tool-result-reference" {
            return Ok(Some(Arc::clone(record)));
        }
        ensure!(
            message.payload.version() == 1,
            "unsupported saved tool result reference"
        );
        let Some(binding) = moves.get(message.payload.content()) else {
            return Ok(Some(Arc::clone(record)));
        };
        ensure!(state.deliveries.iter().any(|delivery| {
            delivery.call_id == binding.current
                && matches!(&delivery.target, ToolDeliveryTarget::Inbox { message_id } if message_id == &message.id)
        }), "saved tool result reference has no matching delivery");
        // The task and message identities still own the original archive;
        // only the reference follows the remapped protocol call identity.
        let mut rewritten = record.as_ref().clone();
        rewritten.message.payload = OpaquePayload::new(
            "pl.core.tool-result-reference",
            1,
            binding.current.clone(),
        )?;
        Ok(Some(Arc::new(rewritten)))
    })?;
    state.inbox = inbox;
    for permission in state.permissions.values_mut() {
        if let Some(binding) = moves.get(&permission.call_id) {
            ensure!(
                permission.tool_id == binding.old.tool_id
                    && compatible_turn(binding, Some(&permission.turn_id)),
                "saved permission conflicts with its assistant call"
            );
            permission.call_id.clone_from(&binding.current);
        }
    }
    for (mut id, preview) in std::mem::take(&mut state.tool_previews) {
        replace_call(&mut id, moves);
        ensure!(
            state.tool_previews.insert(id, preview).is_none(),
            "conflicting saved tool preview identity"
        );
    }
    relocate_interactions(state, moves, plan)
}

fn compatible_turn(binding: &CallMove, turn: Option<&str>) -> bool {
    binding
        .turn
        .as_deref()
        .zip(turn)
        .is_none_or(|(left, right)| left == right)
}

fn replace_call(id: &mut String, moves: &BTreeMap<String, CallMove>) {
    if let Some(binding) = moves.get(id) {
        id.clone_from(&binding.current);
    }
}

fn relocate_interactions(
    state: &mut any_agent::thread::current::ThreadCurrentState,
    moves: &BTreeMap<String, CallMove>,
    plan: &PlanMigration,
) -> Result<()> {
    let mut interactions = BTreeMap::new();
    for (id, mut record) in std::mem::take(&mut state.interactions) {
        let mut key = id;
        if let Some(binding) =
            interaction_tool_call_id(&record.request.id).and_then(|call| moves.get(call))
        {
            ensure!(
                key == record.request.id && compatible_turn(binding, Some(&record.request.turn_id)),
                "saved interaction conflicts with its assistant call"
            );
            ensure!(
                matches!(record.request.payload.format(), "pl.tool.user-input")
                    || record.request.payload.format() == plan.confirmation_format,
                "unknown saved tool interaction cannot be safely re-associated"
            );
            key = tool_interaction_id(&binding.current);
            interactions.insert(
                std::mem::replace(&mut record.request.id, key.clone()),
                key.clone(),
            );
        }
        ensure!(
            state.interactions.insert(key, record).is_none(),
            "conflicting saved interaction identity"
        );
    }
    if let Some(saved) = state.extensions.get_mut(plan.extension) {
        relocate_plan(&mut saved.payload, &interactions, plan)?;
    }
    for record in state.interactions.values_mut() {
        for change in &mut record.extension_mutations {
            if let ExtensionMutation::Put { payload, .. } = change
                && payload.format() == plan.payload_format
            {
                relocate_plan(payload, &interactions, plan)?;
            }
        }
    }
    Ok(())
}

fn relocate_plan(
    payload: &mut OpaquePayload,
    interactions: &BTreeMap<String, String>,
    codec: &PlanMigration,
) -> Result<()> {
    if interactions.is_empty() {
        return Ok(());
    }
    if let Some(upgraded) = (codec.upgrade)(payload)? {
        *payload = upgraded;
    }
    let mut plan: BTreeMap<String, Box<serde_json::value::RawValue>> =
        serde_json::from_str(payload.content())?;
    if let Some(field) = plan.get("pendingInteractionId")
        && let Some(old) = serde_json::from_str::<Option<String>>(field.get())?
        && let Some(current) = interactions.get(&old)
    {
        plan.insert(
            "pendingInteractionId".into(),
            serde_json::value::to_raw_value(current)?,
        );
        *payload = OpaquePayload::new(
            payload.format(),
            payload.version(),
            serde_json::to_string(&plan)?,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod result_reference_tests {
    use super::*;
    use any_agent::thread::ToolDeliveryTarget;
    use any_agent::thread::{
        ToolDelivery, ToolOutcome,
        current::RuntimeEpoch,
        inbox::{InboxRecord, InboxRecords, ThreadMessage},
        task::{LifetimeOwner, TaskKind, TaskRecord, TaskStatus},
    };

    #[test]
    fn relocated_background_call_keeps_original_task_message_and_body() {
        let mut current = ThreadCurrent::new("thread".into(), RuntimeEpoch::new());
        let call = ModelToolCall {
            call_id: "legacy-call".into(),
            tool_id: "exec_command".into(),
            arguments: OpaquePayload::new("application/json", 1, "{}").unwrap(),
            presentation_contract: None,
            rejection: None,
        };
        let task = TaskRecord {
            id: "task:legacy-call".into(),
            kind: TaskKind::Tool,
            lifetime_owner: LifetimeOwner::Thread,
            origin_program_id: None,
            process_domain: None,
            wake_interval: None,
            started_at_ms: None,
            finished_at_ms: None,
            parent_call_id: None,
            invocation: Some(call.clone()),
            call_id: call.call_id.clone(),
            tool_id: call.tool_id.clone(),
            turn_id: "turn".into(),
            revision: 2,
            status: TaskStatus::Succeeded,
            cancel_requested: false,
            external_epoch: None,
            acknowledgement: None,
            started_sequence: Some(1),
        };
        current.state.tasks.insert(task.id.clone(), task.clone());
        let content = vec![ContextContent::Text {
            text: "original frozen 正文".into(),
        }];
        current.state.deliveries = Arc::from([ToolDelivery {
            target: ToolDeliveryTarget::Inbox {
                message_id: "task-result:1".into(),
            },
            call_id: call.call_id.clone(),
            tool_id: call.tool_id.clone(),
            output: any_agent::tool::ToolOutput::from_data(
                serde_json::json!({"exitCode":0}),
                content.clone(),
            ),
            delivered_context: content.clone(),
            outcome: ToolOutcome::Succeeded,
            cancellation_cause: None,
        }]);
        let mut inbox = InboxRecords::default();
        assert!(
            inbox.insert(InboxRecord {
                sequence: 1,
                message: ThreadMessage {
                    id: "task-result:1".into(),
                    source_id: task.id.clone(),
                    kind: any_agent::context::AgentMessageKind::Report,
                    payload: OpaquePayload::new(
                        "pl.core.tool-result-reference",
                        1,
                        call.call_id.clone(),
                    )
                    .unwrap(),
                    context: content.clone(),
                },
            }),
            "fixture inbox record must be admissible"
        );
        current.state.inbox = inbox;
        let moves = BTreeMap::from([(
            call.call_id.clone(),
            CallMove {
                old: call,
                current: "scoped-call".into(),
                turn: Some("turn".into()),
            },
        )]);
        relocate_calls(
            &mut current,
            &moves,
            &PlanMigration {
                extension: "fixture-no-plan",
                payload_format: "fixture-no-plan",
                confirmation_format: "fixture-no-plan",
                upgrade: |_| anyhow::bail!("unexpected plan in background-call fixture"),
            },
        )
        .unwrap();
        assert_eq!(current.state.tasks[&task.id].call_id, "scoped-call");
        assert_eq!(current.state.deliveries[0].call_id, "scoped-call");
        assert_eq!(current.state.deliveries[0].delivered_context, content);
        let message = &current
            .state
            .inbox
            .first()
            .expect("fixture inbox holds one record")
            .message;
        assert_eq!(message.id, "task-result:1");
        assert_eq!(message.source_id, task.id);
        assert_eq!(message.payload.content(), "scoped-call");
        assert_eq!(message.context, content);
    }
}
