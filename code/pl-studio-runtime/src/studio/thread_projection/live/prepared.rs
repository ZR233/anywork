//! Immutable material and resource proofs captured for reliable History admission.
use super::ProjectionError;
use crate::history::{HistorySourceHead, HistoryTurnHead, HistoryTurnState};
use crate::studio::runtime::chat_item::{BodyKey, TOOL_RESULT_FIELD};
use crate::{ExecutionItem, ExecutionShape, ThreadToolState};
use any_agent::{
    context::ResourceReference,
    model::ContentBlock,
    thread::{ThreadEffectBatch, ThreadSnapshot, current::RuntimeEpoch},
};
use std::{collections::BTreeMap, sync::Arc};

pub(in crate::studio) use pl_studio_storage::thread_writer::{
    PreparedHistoryFacts, RetainedResourceFact,
};

/// Session's retained batch pairs one immutable History handoff with its separate wake settlement.
#[derive(Debug, Clone)]
pub(in crate::studio) struct PreparedEffect {
    pub(in crate::studio) history: Arc<PreparedHistoryFacts>,
    pub(in crate::studio) parent_settlement:
        crate::studio::session_runtime::wake_leases::NativeTerminalSettlement,
}

impl std::ops::Deref for PreparedEffect {
    type Target = PreparedHistoryFacts;

    fn deref(&self) -> &Self::Target {
        &self.history
    }
}

pub(crate) fn prepared_turns(
    items: &[ExecutionItem],
    run: RuntimeEpoch,
    effect_sequence: u64,
) -> Result<(Vec<HistoryTurnHead>, BTreeMap<String, crate::Turn>), ProjectionError> {
    let mut heads = Vec::new();
    let mut details = BTreeMap::new();
    for item in items {
        let ExecutionShape::Turn(turn) = item.state() else {
            continue;
        };
        let started_at = turn
            .state()
            .started_at()
            .map(super::history_millis)
            .transpose()?;
        let finished_at = turn
            .state()
            .completed_at()
            .map(super::history_millis)
            .transpose()?;
        let state = match turn.state() {
            crate::TurnState::Queued(_) => HistoryTurnState::Queued,
            crate::TurnState::Running(_) => HistoryTurnState::Running,
            crate::TurnState::Completed(_) => HistoryTurnState::Completed,
            crate::TurnState::Cancelled(_) => HistoryTurnState::Cancelled,
            crate::TurnState::Failed(_) => HistoryTurnState::Failed,
            crate::TurnState::BudgetLimited(_) => HistoryTurnState::BudgetLimited,
        };
        let queued_at = match turn.state() {
            crate::TurnState::Queued(state) => Some(super::history_millis(state.queued_at())?),
            _ => None,
        };
        heads.push(HistoryTurnHead {
            turn_id: item.turn_id.clone(),
            input_id: turn.input_id().map(str::to_owned),
            run_id: Some(run.to_string()),
            state,
            phase: turn.state().phase(),
            context_disposition: crate::ThreadContextDisposition::Active,
            queued_at,
            started_at,
            finished_at,
            updated_at: super::history_millis(item.updated_at)?,
            detail_event_id: None,
        });
        details.insert(
            item.turn_id.clone(),
            crate::Turn {
                input_id: turn.input_id().map(str::to_owned),
                id: item.turn_id.clone(),
                thread_id: item.thread_id.clone(),
                // `Turn.revision` belongs to the Thread-wide monotonic `effect.sequence` domain
                // (matching `prepare_turn_frames`, `project_active_turn`, `publish_last_turn`,
                // `ConversationStateFeed::reflect_terminal`, and `agent_review::baseline`),
                // unlike per-item `ExecutionItem.revision`.
                revision: effect_sequence,
                state: turn.state().clone(),
                updated_at: item.updated_at,
            },
        );
    }
    Ok((heads, details))
}

pub(super) fn history_sources(sources: &[crate::ChatSourceState]) -> Vec<HistorySourceHead> {
    sources
        .iter()
        .map(|source| HistorySourceHead {
            source: source.source.clone(),
            lifecycle: source.lifecycle.clone(),
            started_at: None,
            ended_at: None,
            observed_at: None,
            detail_event_id: None,
        })
        .collect()
}

pub(crate) fn retained_resources(
    effect: &ThreadEffectBatch,
) -> Result<Vec<RetainedResourceFact>, ProjectionError> {
    let mut facts: BTreeMap<_, ResourceReference> = BTreeMap::new();
    let mut retain = |call_id: &str,
                      reference: any_agent::context::ResourceReference|
     -> Result<(), ProjectionError> {
        pl_studio_storage::resource_store::resource_key(reference.id()).map_err(|error| {
            ProjectionError::History(format!("invalid resource reference: {error}"))
        })?;
        let key = (call_id.to_owned(), reference.id().to_owned());
        if let Some(old) = facts.get(&key) {
            if !old.same_material(&reference) {
                return Err(ProjectionError::History(
                    "contradictory delivered resource references".into(),
                ));
            }
        } else {
            facts.insert(key, reference);
        }
        Ok(())
    };
    for delivery in effect.deliveries.iter() {
        for reference in super::super::resource_references(delivery)? {
            retain(&delivery.call_id, reference)?;
        }
    }
    for repair in effect.delivery_repairs.iter() {
        retain(&repair.call_id, repair.reference.clone())?;
    }
    Ok(facts
        .into_iter()
        .map(|((call_id, _), reference)| {
            let turn_id = effect
                .tasks
                .iter()
                .find(|task| task.call_id == call_id)
                .map(|task| task.turn_id.clone());
            RetainedResourceFact {
                call_id,
                turn_id,
                reference,
            }
        })
        .collect())
}

pub(crate) fn review_delivery_facts(
    thread_id: &str,
    effect: &ThreadEffectBatch,
) -> anyhow::Result<Vec<crate::thread_assembler::review_delivery::ReviewDeliveryFact>> {
    use crate::thread_assembler::review_delivery::{
        EXTENSION_PREFIX, ReviewDeliveryFact, ReviewDeliveryFactExt,
    };
    let mut facts = Vec::new();
    for change in effect.extensions.iter() {
        if let any_agent::thread::extensions::ExtensionChange::Put { id, record } = change
            && id.starts_with(EXTENSION_PREFIX)
        {
            let fact = ReviewDeliveryFact::decode(&record.payload)?;
            anyhow::ensure!(
                fact.extension_id() == *id
                    && fact.message.source_id == format!("studio.review:{thread_id}")
                    && fact.terminal_sequence < effect.sequence,
                "review delivery carrier provenance mismatch"
            );
            facts.push(fact);
        }
    }
    Ok(facts)
}

pub(crate) fn original_tool_result_body(
    item: &ExecutionItem,
    state: &ThreadSnapshot,
) -> Option<(BodyKey, Arc<ContentBlock>)> {
    let ExecutionShape::Tool(tool) = item.state() else {
        return None;
    };
    if !matches!(
        tool.state(),
        ThreadToolState::Interrupted(_) | ThreadToolState::Cancelled(_)
    ) || tool.terminal_output().is_some()
    {
        return None;
    }
    let call_id = tool.invocation().tool_call_id();
    let task_id = tool.invocation().task_id().map(str::to_owned).or_else(|| {
        state
            .tasks
            .values()
            .chain(state.terminal_tasks.iter())
            .find(|task| task.call_id == call_id)
            .map(|task| task.id.clone())
    })?;
    let progress = state.tool_progress.get(&task_id)?;
    (!progress.is_empty()).then(|| (BodyKey::host(TOOL_RESULT_FIELD), progress.content()))
}
