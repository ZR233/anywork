//! The immutable product facts consumed by one reliable History commit.

use std::{collections::BTreeMap, sync::Arc};

use any_agent::thread::{current::RuntimeEpoch, inbox::ThreadMessage};
use pl_studio_protocol::Turn;
use serde::{Deserialize, Serialize};

use crate::history::{HistoryEvent, HistorySourceHead, HistoryTurnHead};

use super::{TerminalMaterialRetention, finish_material_bytes};

/// Conservative bookkeeping allowance for one frozen event shell.
const RETAINED_EVENT_OVERHEAD: u64 = 512;

/// Immutable projected content charged before entering the writer qualification lock.
/// The measured value cannot change independently of its charge.
#[derive(Debug, Clone)]
pub struct MeasuredJson<T> {
    value: Arc<T>,
    bytes: u64,
}

impl<T: Serialize> From<T> for MeasuredJson<T> {
    fn from(value: T) -> Self {
        let bytes = any_agent::thread::journal::encoded_json_bytes(&value).unwrap_or(u64::MAX);
        Self {
            value: Arc::new(value),
            bytes,
        }
    }
}

impl<T> std::ops::Deref for MeasuredJson<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

/// The product content one committed effect contributes, projected exactly once.
///
/// It is the output of the Thread's single live projection owner: the same projection that
/// freezes the effect's completion batch and broadcasts its typed changes. The reliable
/// admission queue carries it to the history writer, which commits this exact identity/revision
/// set instead of projecting the effect a second time.
///
/// Every item carries its own **content version** (never the effect sequence that happens to
/// commit it). The writer stores that exact version and confirms it back by identity/version, so a
/// save receipt can never acknowledge a payload it did not write.
#[derive(Debug, Clone)]
pub struct PreparedHistoryFacts {
    /// Effect sequence this batch belongs to; the writer matches it against its admission queue.
    pub sequence: u64,
    /// Original journal timestamp in Unix seconds, retained across publication/ACK retries.
    pub committed_at: i64,
    pub run_id: RuntimeEpoch,
    /// Stateless atomic History events produced by the projection for this effect.
    pub history_events: Arc<[HistoryEvent]>,
    pub history_turns: Arc<[HistoryTurnHead]>,
    pub history_turn_details: MeasuredJson<BTreeMap<String, Turn>>,
    pub history_sources: Arc<[HistorySourceHead]>,
    /// Input admissions and transitions frozen from this effect's original observation cut.
    pub retained_resources: MeasuredJson<Vec<RetainedResourceFact>>,
    /// Turn ID transitioned to a terminal state by this exact effect (`effect.turn`), if any.
    pub terminal_turn_id: Option<String>,
    /// Exact terminal handoff, committed in the same history transaction as its terminal effect.
    pub parent_report: Option<Arc<any_agent::thread::inbox::ThreadMessage>>,
    pub parent_finish: Option<Arc<pl_tool::finish_turn::SavedFinishTurn>>,
    pub terminal_retention: Option<Arc<TerminalMaterialRetention>>,
    /// Immutable diagnostics produced by application CAS changes in this very effect.
    pub review_delivery: Arc<[ReviewDeliveryFact]>,
}

/// The extension is only the CAS carrier. The history receipt retains these exact bytes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewDeliveryFact {
    pub terminal_sequence: u64,
    pub message: ThreadMessage,
}

impl PreparedHistoryFacts {
    /// The report's current share of this batch's charge, before terminal transfer.
    pub fn parent_report_retained_bytes(&self) -> u64 {
        self.parent_report.as_ref().map_or(0, |message| {
            if self.terminal_retention.is_some() {
                0
            } else {
                (message.payload.content().len() as u64)
                    .saturating_mul(2)
                    .saturating_add(message.id.len() as u64)
                    .saturating_add(
                        self.parent_finish
                            .as_deref()
                            .map_or(0, finish_material_bytes),
                    )
                    .saturating_add(256)
            }
        })
    }

    /// One conservative resident estimate used by both the retained projection and the queue.
    /// It counts event shells and payloads, typed heads and details, and delivered resource
    /// proofs. Report content is counted twice because its context carries the same text.
    /// A parent report covered by `terminal_retention` already has its own charge.
    pub fn retained_bytes(&self) -> u64 {
        let parent_report = self.parent_report_retained_bytes();
        let review_delivery = self.review_delivery.iter().fold(0_u64, |bytes, fact| {
            bytes
                .saturating_add((fact.message.payload.content().len() as u64).saturating_mul(2))
                .saturating_add(fact.message.id.len() as u64)
                .saturating_add(256)
        });
        self.history_events
            .iter()
            .fold(0_u64, |bytes, event| {
                bytes
                    .saturating_add(RETAINED_EVENT_OVERHEAD)
                    .saturating_add(event.payload_json.len() as u64)
            })
            .saturating_add(
                (self.history_turns.len() as u64)
                    .saturating_mul(std::mem::size_of::<HistoryTurnHead>() as u64),
            )
            .saturating_add(self.history_turn_details.bytes)
            .saturating_add(
                (self.history_sources.len() as u64)
                    .saturating_mul(std::mem::size_of::<HistorySourceHead>() as u64),
            )
            .saturating_add(self.retained_resources.bytes)
            .saturating_add(
                self.terminal_turn_id
                    .as_ref()
                    .map_or(0, |id| id.len() as u64),
            )
            .saturating_add(parent_report)
            .saturating_add(review_delivery)
    }
}

/// Original ownership proof for a resource actually delivered or repaired in this effect.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RetainedResourceFact {
    pub call_id: String,
    pub turn_id: Option<String>,
    pub reference: any_agent::context::ResourceReference,
}
