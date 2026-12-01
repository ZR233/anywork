//! 从旧日志直接证明的可见正文，不从替换后的上下文补造历史。

use std::borrow::Cow;

use anyhow::Result;
use pl_core::{
    context::{ContextContent, ContextSource},
    thread::{ThreadEffectBatch, journal::ContextChange},
};

use crate::{
    ChatSourceId, ExecutionItem, ExecutionShape, ItemStamp, ThreadContentLifecycle,
    ThreadTextChannel, ThreadTextItem,
    history::{
        HistoryEvent, HistoryEventKind, HistoryOriginalInfo, HistoryTimelineRole,
        milliseconds_from_seconds,
    },
    studio::runtime::chat_item::{atom, build_event_from_draft, completion_draft},
};

pub(super) struct SavedText {
    pub(super) record_id: String,
    pub(super) turn_id: String,
    pub(super) sequence: u64,
    pub(super) committed_at: i64,
    channel: ThreadTextChannel,
    text: String,
}

pub(super) fn observed_text(effect: &ThreadEffectBatch) -> impl Iterator<Item = SavedText> + '_ {
    effect
        .context
        .iter()
        .flat_map(|context| match context {
            ContextChange::Append { records, .. } => records.as_ref(),
            ContextChange::Replace(_) => &[],
        })
        .filter_map(|record| {
            let turn_id = record.turn_id.as_ref().filter(|id| !id.is_empty())?;
            let channel = match &record.source {
                ContextSource::User => ThreadTextChannel::User,
                ContextSource::Assistant => ThreadTextChannel::Final,
                _ => return None,
            };
            let text: String = record
                .content
                .iter()
                .filter_map(|content| match content {
                    ContextContent::Text { text } => Some(text.as_ref()),
                    ContextContent::Opaque { .. }
                    | ContextContent::Media { .. }
                    | ContextContent::Resource { .. } => None,
                })
                .collect();
            if text.is_empty() {
                return None;
            }
            Some(SavedText {
                record_id: record.id.clone(),
                turn_id: turn_id.clone(),
                sequence: effect.sequence,
                committed_at: effect.committed_at,
                channel,
                text,
            })
        })
}

pub(super) fn text_event(
    thread_id: &str,
    text: &SavedText,
    ordinal: u64,
    database_id: &str,
) -> Result<HistoryEvent> {
    let item = ExecutionItem::new(
        text.record_id.clone(),
        ItemStamp {
            thread_id: Cow::Borrowed(thread_id),
            turn_id: Cow::Borrowed(&text.turn_id),
            ordinal,
            revision: text.sequence,
            created_at: text.committed_at,
            updated_at: text.committed_at,
        },
        ExecutionShape::Text(ThreadTextItem::new(
            text.channel,
            text.text.clone(),
            Vec::new(),
            ThreadContentLifecycle::completed(text.committed_at),
        )),
    );
    let kind = if text.channel == ThreadTextChannel::User {
        HistoryEventKind::ItemRecorded
    } else {
        HistoryEventKind::TextCompleted
    };
    completion_event(&item, text.sequence, kind, database_id)
}

pub(super) fn completion_event(
    item: &ExecutionItem,
    sequence: u64,
    kind: HistoryEventKind,
    database_id: &str,
) -> Result<HistoryEvent> {
    let mut atom = atom(item);
    atom.source = ChatSourceId::ForegroundTurn {
        turn_id: item.turn_id.clone(),
    };
    let draft = completion_draft(item, sequence, database_id, None)?;
    let at = milliseconds_from_seconds(item.updated_at)?;
    let mut event = HistoryEvent::new(
        format!("legacy:schema12:visible:{}", draft.item_id),
        kind,
        HistoryTimelineRole::Boundary,
        at,
    );
    event.occurred_at = Some(at);
    event.turn_id = Some(item.turn_id.clone());
    event.entity_id = Some(item.id.clone());
    event.source = Some(atom.source.clone());
    event.tool_name = atom.tool.as_ref().map(|tool| tool.name.clone());
    event.original = Some(HistoryOriginalInfo {
        query_class: draft.query_class.clone(),
        parent_id: draft.parent_id.as_ref().map(|id| id.as_str().to_owned()),
        original_kind: atom.kind,
        tool_name: event.tool_name.clone(),
    });
    build_event_from_draft(&mut event, &atom, &draft, database_id, Vec::new())?;
    Ok(event)
}
