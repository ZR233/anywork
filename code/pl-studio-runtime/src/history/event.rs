//! Schema 28 event envelopes and typed business row heads.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{HistoryBusinessRowHead, HistoryError, HistoryEventMeta, HistoryEventRecord, Result};
use crate::resource_store::ResourceContentRef;

pub const EVENT_SCHEMA: &str = "anywork.event/3";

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
    pub receipt_ref: Option<ResourceContentRef>,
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
pub(crate) struct BusinessFactEnvelope {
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
            "invalid Schema 28 product event contract".into(),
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

pub(crate) fn decode_business_head_from_record(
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

/// Task receipts are cold internal evidence, not part of the public event payload.
pub(crate) fn public_event(mut record: HistoryEventRecord) -> Result<HistoryEventRecord> {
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
