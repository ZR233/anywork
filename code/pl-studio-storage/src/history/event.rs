//! Schema 29 event envelopes and typed business row heads.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{HistoryBusinessRowHead, HistoryError, HistoryEventMeta, HistoryEventRecord, Result};
use crate::resource_store::ResourceReference;

pub const EVENT_SCHEMA: &str = "anywork.event/3";

pub(super) fn is_resource_candidate(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.contains_key("resourceId")
            && (fields.contains_key("bytes") || fields.contains_key("mediaType"))
    })
}

/// Product-owned slots shared by validation, timeline grants and export. Inline
/// producer data is opaque. An original receipt may be exported but is not a grant.
pub(crate) fn visit_product_resource_slots(
    payload: &Value,
    include_receipt: bool,
    mut visit: impl FnMut(&str, &Value) -> Result<()>,
) -> Result<()> {
    let mut candidate = |path: &str, value: &Value| {
        if is_resource_candidate(value) {
            visit(path, value)?;
        }
        Ok(())
    };
    for (key, value) in payload.as_object().into_iter().flatten() {
        match key.as_str() {
            "text"
            | "arguments"
            | "result"
            | "resource"
            | "command"
            | "error"
            | "stdoutRef"
            | "stderrRef"
            | "patchRef"
            | "codeRef"
            | "outputRef"
            | "contentRef"
            | "toolDataRef"
            | "caption"
            | "modelRecoveryFailureRef" => {
                candidate(&format!("/{key}"), value)?;
            }
            "receiptRef" if include_receipt => candidate("/receiptRef", value)?,
            "content" => match value {
                Value::Object(entries) => {
                    for (key, field) in entries {
                        let escaped = key.replace('~', "~0").replace('/', "~1");
                        candidate(&format!("/content/{escaped}"), field)?;
                    }
                }
                Value::Array(entries) => {
                    for (index, field) in entries.iter().enumerate() {
                        candidate(&format!("/content/{index}"), field)?;
                    }
                }
                _ => {}
            },
            "meta" if value["wait"]["kind"] == "deferred" => {
                candidate("/meta/wait/presentation", &value["wait"]["presentation"])?;
            }
            "data" => {
                let file_change = payload["meta"]["entityKind"] == "fileChange";
                for (field, data) in value.as_object().into_iter().flatten() {
                    match field.as_str() {
                        "path" | "summary" if file_change => {
                            candidate(&format!("/data/{field}"), data)?;
                        }
                        "attachments" => visit_array_slots(
                            data,
                            "/data/attachments",
                            &["/filename", "/resourceRef"],
                            &mut candidate,
                        )?,
                        "state" => visit_array_slots(
                            &data["output"]["attachments"],
                            "/data/state/output/attachments",
                            &["/filename", "/resourceRef"],
                            &mut candidate,
                        )?,
                        _ => {}
                    }
                }
            }
            "files" => visit_array_slots(
                value,
                "/files",
                &[
                    "/filename",
                    "/from",
                    "/message",
                    "/origin/path",
                    "/path",
                    "/resource",
                    "/url",
                ],
                &mut candidate,
            )?,
            "outputArtifacts" => {
                for (index, part) in value.as_array().into_iter().flatten().enumerate() {
                    let path = format!("/outputArtifacts/{index}");
                    candidate(&path, part)?;
                    let preview = &part["fileDisplay"];
                    candidate(&format!("{path}/fileDisplay/caption"), &preview["caption"])?;
                    visit_array_slots(
                        &preview["files"],
                        &format!("{path}/fileDisplay/files"),
                        &["/filename", "/message", "/origin/path", "/resource", "/url"],
                        &mut candidate,
                    )?;
                    candidate(
                        &format!("{path}/payload/content"),
                        &part["payload"]["content"],
                    )?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn visit_array_slots(
    value: &Value,
    path: &str,
    fields: &[&str],
    mut candidate: impl FnMut(&str, &Value) -> Result<()>,
) -> Result<()> {
    for (index, entry) in value.as_array().into_iter().flatten().enumerate() {
        for field in fields {
            if let Some(value) = entry.pointer(field) {
                candidate(&format!("{path}/{index}{field}"), value)?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventPayloadEnvelope {
    pub contract: String,
    #[serde(rename = "type")]
    pub item_type: String,
    pub meta: HistoryEventMeta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<EventDisplayHead>,
    #[serde(default)]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_order: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_ref: Option<ResourceReference>,
    /// Named payload fields (e.g. `text`, `arguments`, `result`, `stdoutRef`).
    #[serde(flatten)]
    pub fields: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventDisplayHead {
    pub status: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_preview"
    )]
    pub preview: Option<serde_json::Value>,
}

fn present_preview<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BusinessEnvelope<T> {
    pub head: T,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BusinessFactEnvelope {
    #[serde(rename = "type")]
    pub fact_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(flatten)]
    pub fields: serde_json::Map<String, serde_json::Value>,
}

pub(super) fn decode_product_payload(payload_json: &str) -> Result<EventPayloadEnvelope> {
    let envelope: EventPayloadEnvelope = serde_json::from_str(payload_json)?;
    if envelope.contract != EVENT_SCHEMA
        || ["bodies", "contentCatalog", "dataRef"]
            .iter()
            .any(|key| envelope.fields.contains_key(*key))
    {
        return Err(HistoryError::Integrity(
            "invalid product event contract".into(),
        ));
    }
    Ok(envelope)
}

pub fn decode_event_envelope(record: &HistoryEventRecord) -> Result<EventPayloadEnvelope> {
    if record.payload_schema != EVENT_SCHEMA {
        return Err(HistoryError::Integrity(format!(
            "unsupported event payload schema {}",
            record.payload_schema
        )));
    }
    decode_product_payload(&record.payload_json)
}

pub fn decode_business_head_from_record(
    record: &HistoryEventRecord,
) -> Result<HistoryBusinessRowHead> {
    let scope = record
        .row_scope
        .ok_or_else(|| HistoryError::Integrity("business record has no row_scope".into()))?;
    let expected_schema = match scope {
        super::HistoryBusinessRowScope::Turn => "anywork.turn/1",
        super::HistoryBusinessRowScope::Source => "anywork.source/1",
        super::HistoryBusinessRowScope::Cost => "anywork.cost/1",
        super::HistoryBusinessRowScope::Accounting => "anywork.accounting/1",
    };
    if record.payload_schema != expected_schema {
        return Err(HistoryError::Integrity(format!(
            "business row payload_schema {} does not match {expected_schema}",
            record.payload_schema
        )));
    }
    decode_business_head_raw(scope, &record.payload_json)
}

pub(crate) fn decode_business_head_raw(
    scope: super::HistoryBusinessRowScope,
    payload_json: &str,
) -> Result<HistoryBusinessRowHead> {
    match scope {
        super::HistoryBusinessRowScope::Turn => {
            let envelope: BusinessEnvelope<super::HistoryTurnHead> =
                serde_json::from_str(payload_json)?;
            Ok(HistoryBusinessRowHead::Turn(envelope.head))
        }
        super::HistoryBusinessRowScope::Source => {
            let envelope: BusinessEnvelope<super::HistorySourceHead> =
                serde_json::from_str(payload_json)?;
            Ok(HistoryBusinessRowHead::Source(envelope.head))
        }
        super::HistoryBusinessRowScope::Cost => {
            let envelope: BusinessEnvelope<super::HistoryCostHead> =
                serde_json::from_str(payload_json)?;
            Ok(HistoryBusinessRowHead::Cost(envelope.head))
        }
        super::HistoryBusinessRowScope::Accounting => {
            let envelope: BusinessEnvelope<super::HistoryAccountingHead> =
                serde_json::from_str(payload_json)?;
            Ok(HistoryBusinessRowHead::Accounting(envelope.head))
        }
    }
}

/// A source database cut belongs to the host, not to public history or run exports.
pub const PRIVATE_INPUT_CUT_FIELD: &str = "privateInputCut";

pub(super) fn without_private_input_cut(
    mut record: HistoryEventRecord,
) -> Result<HistoryEventRecord> {
    if record.payload_json.contains(PRIVATE_INPUT_CUT_FIELD) {
        let mut payload: Value = serde_json::from_str(&record.payload_json)?;
        if let Some(fields) = payload.as_object_mut()
            && fields.remove(PRIVATE_INPUT_CUT_FIELD).is_some()
        {
            record.payload_json = serde_json::to_string(&payload)?;
        }
    }
    Ok(record)
}

/// Task receipts and accepted reference cuts are internal evidence, not public payload.
pub fn public_event(mut record: HistoryEventRecord) -> Result<HistoryEventRecord> {
    record = without_private_input_cut(record)?;
    if record.payload_json.contains("receiptRef") {
        let mut payload: Value = serde_json::from_str(&record.payload_json)?;
        if let Some(fields) = payload.as_object_mut()
            && fields.remove("receiptRef").is_some()
        {
            record.payload_json = serde_json::to_string(&payload)?;
        }
    }
    Ok(record)
}
