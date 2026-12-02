//! Report text decoded from the successful author's saved producer receipt.
use super::order;
use crate::{ExecutionItem, ExecutionShape};
use crate::{ThreadContentLifecycle, ThreadTextChannel, ThreadTextItem};
use any_agent::thread::ToolOutcome;

pub(super) fn project_completion(
    thread_id: &str,
    turn_id: &str,
    delivery: &any_agent::thread::ToolDelivery,
    revision: u64,
    at: i64,
) -> Option<ExecutionItem> {
    let summary = completion_summary(delivery)?;
    Some(ExecutionItem::new(
        order::completion_id(&delivery.call_id),
        crate::ItemStamp {
            thread_id: std::borrow::Cow::Owned(thread_id.into()),
            turn_id: std::borrow::Cow::Owned(turn_id.into()),
            ordinal: 0,
            revision,
            created_at: at,
            updated_at: at,
        },
        ExecutionShape::Text(ThreadTextItem::new(
            ThreadTextChannel::Final,
            summary,
            Vec::new(),
            ThreadContentLifecycle::completed(at),
        )),
    ))
}

fn completion_summary(delivery: &any_agent::thread::ToolDelivery) -> Option<String> {
    committed_finish(delivery).map(|report| report.message)
}

pub(crate) fn committed_finish(
    delivery: &any_agent::thread::ToolDelivery,
) -> Option<pl_tool::finish_turn::SavedFinishTurn> {
    // `finish_turn` is accepted only as a saved-history identity. The current
    // Program-only author submits a report without controlling the Agent Step.
    // Nested deliveries carry the same producer details as top-level history.
    if !matches!(
        delivery.tool_id.as_str(),
        pl_tool::finish_turn::TOOL_SUBMIT_REPORT | "finish_turn"
    ) || !matches!(delivery.outcome, ToolOutcome::Succeeded)
    {
        return None;
    }
    pl_tool::finish_turn::saved_report(delivery.output.details())
        .ok()
        .flatten()
}
