//! Public visibility for tool history bodies. The immutable producer receipts retain all bytes.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::history::{HistoryError, HistoryEventKind, HistoryEventRecord, Result};
use crate::studio::{
    runtime::chat_item::{TOOL_OUTPUT_ARTIFACTS_FIELD, TOOL_RESULT_FIELD},
    storage::tool_task::BODY_KEY as PRIVATE_RECEIPT,
    thread_projection::order::tool_id,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ToolBodyVisibility {
    #[default]
    Ordinary,
    SensitiveQuestion,
    SensitiveForwarder,
}

impl ToolBodyVisibility {
    pub(crate) fn hides(self, key: &str) -> bool {
        match key {
            PRIVATE_RECEIPT => true,
            TOOL_OUTPUT_ARTIFACTS_FIELD => self != Self::Ordinary,
            TOOL_RESULT_FIELD => self == Self::SensitiveForwarder,
            _ => false,
        }
    }

    pub(crate) fn hidden_key_count(self) -> usize {
        match self {
            Self::Ordinary => 1,
            Self::SensitiveQuestion => 2,
            Self::SensitiveForwarder => 3,
        }
    }

    pub(crate) fn shows_manifest(self, entry: &crate::history::HistoryBodyManifestEntry) -> bool {
        !self.hides(&entry.key)
            && entry
                .reference
                .as_ref()
                .is_none_or(|reference| !self.hides(&reference.body_key))
    }

    pub(crate) fn public_record(
        self,
        mut record: HistoryEventRecord,
    ) -> Result<HistoryEventRecord> {
        // Native completion events carry the canonical receipt. Their public payloads still
        // carry the typed question and answer bodies, along with the normal display metadata.
        if !matches!(
            record.kind,
            HistoryEventKind::ToolCompleted | HistoryEventKind::ToolBackgrounded
        ) {
            return Ok(record);
        }
        let mut payload = event_payload(&record)?;
        if let Some(bodies) = payload.get_mut("bodies").and_then(Value::as_array_mut) {
            let count = bodies.len();
            bodies.retain(|body| {
                !body["key"].as_str().is_some_and(|key| self.hides(key))
                    && !body["reference"]["bodyKey"]
                        .as_str()
                        .is_some_and(|key| self.hides(key))
            });
            if bodies.len() != count {
                record.payload_json = serde_json::to_string(&payload)?;
            }
        }
        Ok(record)
    }
}

pub(crate) enum ToolCompletion {
    Other,
    SensitiveQuestion,
    ForwardedCalls(Vec<String>),
}

#[derive(Debug)]
pub(crate) struct ToolCompletionOrigin {
    turn: String,
    run: String,
    seq: u64,
}

impl ToolCompletionOrigin {
    pub(crate) fn from_record(record: &HistoryEventRecord, call: &str) -> Option<Self> {
        let original = tool_id(call);
        if record.kind != HistoryEventKind::ToolCompleted
            || record.call_id.as_deref() != Some(call)
            || record.event_id != original
            || record.entity_id.as_deref() != Some(original.as_str())
        {
            return None;
        }
        Some(Self {
            turn: record.turn_id.as_ref().filter(|id| !id.is_empty())?.clone(),
            run: record.run_id.as_ref().filter(|id| !id.is_empty())?.clone(),
            seq: record.seq,
        })
    }

    pub(crate) fn precedes_in_original_run(&self, parent: &Self) -> bool {
        self.run == parent.run
            && self.turn == parent.turn
            // Prepared events have no SQLite sequence yet. Live compares only child records
            // already observed before this parent in the prepared effect stream.
            && if self.seq == 0 {
                parent.seq == 0
            } else {
                self.seq < parent.seq
            }
    }
}

pub(crate) fn tool_completion(record: &HistoryEventRecord) -> Result<ToolCompletion> {
    if record.kind != HistoryEventKind::ToolCompleted || record.payload_schema != "anywork.event/1"
    {
        return Ok(ToolCompletion::Other);
    }
    let indexed_name = record.tool_name.as_deref().filter(|name| !name.is_empty());
    let legacy_payload = indexed_name
        .is_none()
        .then(|| event_payload(record))
        .transpose()?;
    let name = indexed_name.or_else(|| {
        legacy_payload
            .as_ref()
            .and_then(|payload| payload["meta"]["tool"]["name"].as_str())
    });
    match name {
        Some("request_user_input") => {
            let payload = legacy_payload.map_or_else(|| event_payload(record), Ok)?;
            let input = &payload["data"]["userInput"];
            let state = &input["state"];
            if payload["meta"]["entityKind"] == "interaction"
                && state["kind"] == "resolved"
                && state["answers"].as_array().is_some_and(|answers| {
                    answers
                        .iter()
                        .any(|answer| answer["redacted"] == Value::Bool(true))
                })
            {
                return Ok(ToolCompletion::SensitiveQuestion);
            }
        }
        Some(pl_tool::lua::TOOL_RUN_CODE) => {
            let payload = legacy_payload.map_or_else(|| event_payload(record), Ok)?;
            let state = &payload["data"]["state"];
            // Lua obtains these identities from the Program's own TaskAccess after proving
            // transparent forwarding. The children own their individual public results.
            if payload["meta"]["presentationContract"] == pl_tool::lua::PRESENTATION_CONTRACT
                && state["kind"] == "succeeded"
                && let Some(ids) = state["output"]["forwardedCallIds"].as_array()
                && !ids.is_empty()
            {
                let mut unique = BTreeSet::new();
                let mut calls = Vec::with_capacity(ids.len());
                for id in ids {
                    let Some(id) = id.as_str().filter(|id| {
                        !id.is_empty()
                            && Some(*id) != record.call_id.as_deref()
                            && unique.insert(*id)
                    }) else {
                        return Ok(ToolCompletion::Other);
                    };
                    calls.push(id.to_owned());
                }
                return Ok(ToolCompletion::ForwardedCalls(calls));
            }
        }
        _ => {}
    }
    Ok(ToolCompletion::Other)
}

fn event_payload(record: &HistoryEventRecord) -> Result<Value> {
    serde_json::from_str(&record.payload_json)
        .map_err(|_| HistoryError::Integrity("invalid tool history payload".into()))
}
