//! Public visibility for tool history bodies. The immutable producer receipts retain all bytes.

use serde_json::Value;

use crate::history::{HistoryError, HistoryEventKind, HistoryEventRecord, Result};
use crate::studio::{
    runtime::chat_item::{TOOL_OUTPUT_ARTIFACTS_FIELD, TOOL_RESULT_FIELD},
    storage::tool_task::BODY_KEY as PRIVATE_RECEIPT,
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
    ForwardedCall(String),
}

pub(crate) fn tool_completion(record: &HistoryEventRecord) -> Result<ToolCompletion> {
    if record.kind != HistoryEventKind::ToolCompleted || record.payload_schema != "anywork.event/1"
    {
        return Ok(ToolCompletion::Other);
    }
    match record.tool_name.as_deref() {
        Some("request_user_input") => {
            let payload = event_payload(record)?;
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
            let payload = event_payload(record)?;
            let state = &payload["data"]["state"];
            // Lua sets this provenance only for a successful, complete return of nested results
            // without independent prints or non-text output. For a single returned question the
            // standalone receipt carries all public answers, so neither duplicate output body
            // is needed. Other Programs keep their own produced output.
            if payload["meta"]["presentationContract"] == pl_tool::lua::PRESENTATION_CONTRACT
                && state["kind"] == "succeeded"
                && let Some(ids) = state["output"]["forwardedCallIds"].as_array()
                && let [id] = ids.as_slice()
                && let Some(id) = id.as_str().filter(|id| !id.is_empty())
            {
                return Ok(ToolCompletion::ForwardedCall(id.to_owned()));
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
