//! 从旧日志配对原模型调用和终态交付。

use std::{borrow::Cow, collections::BTreeMap};

use anyhow::Result;
use pl_core::{
    model::ModelToolCall,
    thread::{AttemptOutcome, ThreadEffectBatch, ToolDelivery, ToolDeliveryTarget},
};

use crate::{
    ItemStamp,
    history::{HistoryEvent, HistoryEventKind},
    studio::thread_projection::project_terminal_call,
};

use super::presentation::completion_event;

#[derive(Default)]
pub(super) struct SavedTools {
    // 同一 ID 出现多次时证据不唯一，保留原始 effect，省略可见工具项。
    calls: BTreeMap<String, Option<SavedCall>>,
    deliveries: BTreeMap<String, Option<SavedDelivery>>,
}

struct SavedCall {
    call: ModelToolCall,
    turn_id: String,
    sequence: u64,
    ordinal: usize,
    committed_at: i64,
}

struct SavedDelivery {
    delivery: ToolDelivery,
    sequence: u64,
    committed_at: i64,
}

pub(super) struct SavedTool<'a> {
    call: &'a SavedCall,
    delivery: &'a SavedDelivery,
}

impl SavedTools {
    pub(super) fn observe(&mut self, effect: &ThreadEffectBatch) {
        if let Some(attempt) = &effect.attempt
            && let AttemptOutcome::Committed(output) = &attempt.outcome
        {
            for (index, call) in output.tool_calls.iter().enumerate() {
                if call.call_id.is_empty() || call.tool_id.is_empty() {
                    continue;
                }
                self.calls
                    .entry(call.call_id.clone())
                    .and_modify(|saved| *saved = None)
                    .or_insert_with(|| {
                        Some(SavedCall {
                            call: call.clone(),
                            turn_id: attempt.turn_id.clone(),
                            sequence: effect.sequence,
                            ordinal: index + 1,
                            committed_at: effect.committed_at,
                        })
                    });
            }
        }
        for delivery in effect.deliveries.iter() {
            // 交付给父工具或 inbox 的记录没有此处所需的独立展示归属。
            if !matches!(delivery.target, ToolDeliveryTarget::CallResult) {
                continue;
            }
            self.deliveries
                .entry(delivery.call_id.clone())
                .and_modify(|saved| *saved = None)
                .or_insert_with(|| {
                    Some(SavedDelivery {
                        delivery: delivery.clone(),
                        sequence: effect.sequence,
                        committed_at: effect.committed_at,
                    })
                });
        }
    }

    pub(super) fn completed(&self) -> impl Iterator<Item = SavedTool<'_>> {
        self.calls.values().filter_map(|call| {
            let call = call.as_ref()?;
            let delivery = self.deliveries.get(&call.call.call_id)?.as_ref()?;
            (call.sequence <= delivery.sequence && call.call.tool_id == delivery.delivery.tool_id)
                .then_some(SavedTool { call, delivery })
        })
    }
}

impl SavedTool<'_> {
    pub(super) fn position(&self) -> (u64, usize) {
        (self.call.sequence, self.call.ordinal)
    }

    pub(super) fn event(
        &self,
        thread_id: &str,
        ordinal: u64,
        database_id: &str,
    ) -> Result<HistoryEvent> {
        let delivery = self.delivery;
        let item = project_terminal_call(
            &self.call.call,
            &delivery.delivery,
            ItemStamp {
                thread_id: Cow::Borrowed(thread_id),
                turn_id: Cow::Borrowed(&self.call.turn_id),
                ordinal,
                revision: delivery.sequence,
                created_at: self.call.committed_at,
                updated_at: delivery.committed_at,
            },
        )?;
        let mut event = completion_event(
            &item,
            delivery.sequence,
            HistoryEventKind::ToolCompleted,
            database_id,
        )?;
        event.call_id = Some(self.call.call.call_id.clone());
        Ok(event)
    }
}
