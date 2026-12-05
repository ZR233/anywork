//! Hybrid 16 KiB body packing and unified read helpers for Schema 26 events.

use std::sync::Arc;

use base64::Engine as _;
use sea_orm::ConnectionTrait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    BODY_CHUNK_BYTES, HistoryBody, HistoryBodyManifestEntry, HistoryBodyRole,
    HistoryBusinessRowHead, HistoryError, HistoryEvent, HistoryEventBodyRef, HistoryEventKind,
    HistoryEventMeta, HistoryEventRecord, HistoryReader, INLINE_BODY_MAX_BYTES,
    INLINE_EVENT_MAX_BYTES, Result,
};

#[derive(Debug, Clone)]
pub struct PendingBody {
    pub key: String,
    pub role: HistoryBodyRole,
    pub media_type: Option<String>,
    pub bytes: Arc<[u8]>,
}

impl PendingBody {
    pub fn new(
        key: impl Into<String>,
        role: HistoryBodyRole,
        media_type: Option<String>,
        bytes: impl Into<Arc<[u8]>>,
    ) -> Self {
        Self {
            key: key.into(),
            role,
            media_type,
            bytes: bytes.into(),
        }
    }
}

/// Packs event bodies using the 16 KiB hybrid contract:
/// - Valid UTF-8 text/JSON with `len <= 16 KiB` and per-event inline sum `<= 16 KiB`
///   (excluding `Attachment`) is stored as `"inlineText"` in `payload_json.bodies[]`.
/// - Larger bodies, budget overflow, or binary/attachment payloads go to `history_bodies`
///   + `history_body_chunks` and record a `HistoryEventBodyRef`.
pub fn pack_bodies(
    event: &mut HistoryEvent,
    pending: Vec<PendingBody>,
    database_id: &str,
) -> Result<Vec<HistoryBodyManifestEntry>> {
    if database_id.is_empty() && !pending.is_empty() {
        return Err(HistoryError::InvalidEvent(
            "history database identity is required when packing bodies".into(),
        ));
    }
    let mut inline_used: usize = 0;
    let mut manifest = Vec::with_capacity(pending.len());
    for item in pending {
        let byte_length = item.bytes.len() as u64;
        let can_inline = item.role != HistoryBodyRole::Attachment
            && item.bytes.len() <= INLINE_BODY_MAX_BYTES
            && inline_used
                .checked_add(item.bytes.len())
                .is_some_and(|total| total <= INLINE_EVENT_MAX_BYTES);
        if can_inline && let Ok(text) = std::str::from_utf8(&item.bytes) {
            inline_used += item.bytes.len();
            manifest.push(HistoryBodyManifestEntry {
                key: item.key,
                role: item.role.as_str().to_owned(),
                byte_length,
                media_type: item.media_type,
                inline_text: Some(text.to_owned()),
                reference: None,
            });
            continue;
        }
        let mut body = HistoryBody::new(item.key.clone(), item.role.clone(), item.bytes);
        body.media_type = item.media_type.clone();
        let reference = HistoryEventBodyRef {
            database_id: database_id.to_owned(),
            owner_event_id: event.event_id.clone(),
            body_key: item.key.clone(),
            body_id: body.body_id.clone(),
            byte_start: 0,
            byte_length,
        };
        manifest.push(HistoryBodyManifestEntry {
            key: item.key,
            role: item.role.as_str().to_owned(),
            byte_length,
            media_type: item.media_type,
            inline_text: None,
            reference: Some(reference),
        });
        event.bodies.push(body);
    }
    Ok(manifest)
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
    pub data: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_ref: Option<HistoryEventBodyRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contents_ref: Option<HistoryEventBodyRef>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_content_catalog: bool,
    #[serde(default)]
    pub bodies: Vec<HistoryBodyManifestEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_order: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<i64>,
}

pub const EVENT_SCHEMA: &str = "anywork.event/2";
pub const EVENT_PREVIEW_MAX_BYTES: usize = 4 * 1024;
pub(crate) const EVENT_DATA: &str = "history.event.data";
pub(crate) const EVENT_CONTENTS: &str = "history.event.contents";

/// Prepared public status and opaque author-owned display data.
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

/// Store a single immutable value through the same body/chunk writer used by
/// attachments and ordinary text. IDs are stable when an event is retried.
fn external_json(
    event: &mut HistoryEvent,
    database_id: &str,
    name: &str,
    bytes: Vec<u8>,
) -> Result<HistoryEventBodyRef> {
    external_value(
        event,
        database_id,
        name,
        HistoryBodyRole::Other { name: name.into() },
        Some("application/json".into()),
        bytes,
    )
}

fn external_value(
    event: &mut HistoryEvent,
    database_id: &str,
    name: &str,
    role: HistoryBodyRole,
    media_type: Option<String>,
    bytes: Vec<u8>,
) -> Result<HistoryEventBodyRef> {
    let body_id = format!(
        "event-content:{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(
            serde_json::to_vec(&[&event.event_id, name])?
        ))
    );
    let byte_length = bytes.len() as u64;
    event.bodies.push(HistoryBody {
        body_id: body_id.clone(),
        body_key: name.into(),
        role,
        media_type,
        bytes: bytes.into(),
    });
    Ok(HistoryEventBodyRef {
        database_id: database_id.into(),
        owner_event_id: event.event_id.clone(),
        body_key: name.into(),
        body_id,
        byte_start: 0,
        byte_length,
    })
}

pub(crate) fn prepare_event_envelope(
    event: &mut HistoryEvent,
    database_id: &str,
    mut envelope: EventPayloadEnvelope,
) -> Result<()> {
    if let Some(head) = &mut envelope.head
        && head
            .preview
            .as_ref()
            .map(serde_json::to_vec)
            .transpose()?
            .is_some_and(|encoded| encoded.len() > EVENT_PREVIEW_MAX_BYTES)
    {
        head.preview = None;
    }
    let data = serde_json::to_vec(&envelope.data)?;
    if !envelope.data.is_null() && data.len() > EVENT_PREVIEW_MAX_BYTES {
        envelope.data_ref = Some(external_json(event, database_id, EVENT_DATA, data)?);
        envelope.data = serde_json::Value::Null;
    }
    let mut encoded = serde_json::to_string(&envelope)?;
    if encoded.len() > super::HEAD_MAX_BYTES && !envelope.bodies.is_empty() {
        for entry in &mut envelope.bodies {
            if is_public_body_key(&entry.key)
                && let Some(text) = entry.inline_text.take()
            {
                entry.reference = Some(external_value(
                    event,
                    database_id,
                    &entry.key,
                    HistoryBodyRole::from_string(entry.role.clone()),
                    entry.media_type.clone(),
                    text.into_bytes(),
                )?);
            }
        }
        encoded = serde_json::to_string(&envelope)?;
    }
    if encoded.len() > super::HEAD_MAX_BYTES && !envelope.bodies.is_empty() {
        let (public, retained): (Vec<_>, Vec<_>) = std::mem::take(&mut envelope.bodies)
            .into_iter()
            .partition(|entry| {
                is_public_body_key(&entry.key)
                    && entry
                        .reference
                        .as_ref()
                        .is_none_or(|reference| is_public_body_key(&reference.body_key))
            });
        envelope.bodies = retained;
        let mut prefix_size = 0;
        let mut aliases = Vec::new();
        for entry in public {
            let bytes = serde_json::to_vec(&entry)?.len() + 1;
            if prefix_size + bytes <= EVENT_PREVIEW_MAX_BYTES {
                prefix_size += bytes;
                envelope.bodies.push(entry);
            } else if entry.reference.as_ref().is_some_and(|reference| {
                reference.owner_event_id == event.event_id
                    && reference.body_key == entry.key
                    && reference.byte_start == 0
                    && reference.byte_length == entry.byte_length
            }) {
                envelope.has_content_catalog = true;
            } else {
                aliases.push(entry);
            }
        }
        if !aliases.is_empty() {
            envelope.contents_ref = Some(external_json(
                event,
                database_id,
                EVENT_CONTENTS,
                serde_json::to_vec(&aliases)?,
            )?);
        }
        encoded = serde_json::to_string(&envelope)?;
    }
    if encoded.len() > super::HEAD_MAX_BYTES && !envelope.data.is_null() {
        envelope.data_ref = Some(external_json(
            event,
            database_id,
            EVENT_DATA,
            serde_json::to_vec(&envelope.data)?,
        )?);
        envelope.data = serde_json::Value::Null;
        encoded = serde_json::to_string(&envelope)?;
    }
    if encoded.len() > super::HEAD_MAX_BYTES {
        return Err(HistoryError::InvalidEvent(
            "history event metadata exceeds the envelope budget".into(),
        ));
    }
    event.payload_schema = EVENT_SCHEMA.into();
    event.payload_json = encoded;
    Ok(())
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BusinessEnvelope<T> {
    pub head: T,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<HistoryBodyManifestEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BusinessFactEnvelope {
    #[serde(rename = "type")]
    pub fact_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<HistoryBodyManifestEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnyBodiesContainer {
    #[serde(default)]
    bodies: Vec<HistoryBodyManifestEntry>,
}

/// Reads one named receipt in the caller's committed snapshot and verifies its body binding.
pub(super) async fn committed_named_body(
    db: &impl ConnectionTrait,
    database_id: &str,
    event: &HistoryEventRecord,
    key: &str,
) -> Result<Option<Vec<u8>>> {
    committed_manifest_body(db, database_id, event, key, true).await
}

/// Product bodies imported from v24 may use a logical key distinct from the physical key or
/// reference an earlier immutable owner. Task receipts always require their exact owner/key.
pub(super) async fn committed_manifest_body(
    db: &impl ConnectionTrait,
    database_id: &str,
    event: &HistoryEventRecord,
    key: &str,
    require_exact_owner: bool,
) -> Result<Option<Vec<u8>>> {
    let manifest: AnyBodiesContainer = serde_json::from_str(&event.payload_json)?;
    let mut entries = manifest.bodies.into_iter().filter(|entry| entry.key == key);
    let Some(entry) = entries.next() else {
        return Ok(None);
    };
    if entries.next().is_some() {
        return Err(HistoryError::Integrity(format!(
            "duplicate history body {key}"
        )));
    }
    match (entry.inline_text, entry.reference) {
        (Some(text), None) if text.len() as u64 == entry.byte_length => Ok(Some(text.into_bytes())),
        (None, Some(reference))
            if reference.database_id == database_id
                && (!require_exact_owner
                    || (reference.owner_event_id == event.event_id
                        && reference.body_key == key))
                && reference.byte_start == 0
                && reference.byte_length == entry.byte_length =>
        {
            let body = super::db::body(db, &reference.body_id)
                .await?
                .ok_or_else(|| HistoryError::Integrity(format!("missing history body {key}")))?;
            if body.owner != reference.owner_event_id
                || body.key != reference.body_key
                || body.length != entry.byte_length
                || (require_exact_owner
                    && (body.role.as_str() != entry.role || body.media_type != entry.media_type))
            {
                return Err(HistoryError::Integrity(format!(
                    "history body metadata differs for {key}"
                )));
            }
            super::db::read_verified_body(db, &body).await.map(Some)
        }
        _ => Err(HistoryError::Integrity(format!(
            "invalid history body entry {key}"
        ))),
    }
}

pub fn decode_event_envelope(record: &HistoryEventRecord) -> Result<EventPayloadEnvelope> {
    if !matches!(
        record.payload_schema.as_str(),
        EVENT_SCHEMA | "anywork.event/1"
    ) {
        return Err(HistoryError::Integrity(format!(
            "unsupported event payload schema {}",
            record.payload_schema
        )));
    }
    Ok(serde_json::from_str(&record.payload_json)?)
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

/// Reads an event's named body transparently from either inline UTF-8 text in `payload_json.bodies[]`
/// (zero extra SQLite reads) or 64 KiB BLOB chunks in `history_bodies`.
pub async fn read_event_body_bytes(
    reader: &HistoryReader,
    event: &HistoryEventRecord,
    body_key: &str,
    max_bytes: Option<usize>,
) -> Result<Option<Vec<u8>>> {
    if let Ok(container) = serde_json::from_str::<AnyBodiesContainer>(&event.payload_json)
        && let Some(entry) = container
            .bodies
            .into_iter()
            .find(|item| item.key == body_key)
    {
        if let Some(inline) = entry.inline_text {
            let bytes = inline.into_bytes();
            if bytes.len() as u64 != entry.byte_length {
                return Err(HistoryError::Integrity(format!(
                    "inline body {} declared {} bytes but decoded to {}",
                    body_key,
                    entry.byte_length,
                    bytes.len()
                )));
            }
            enforce_max(bytes.len(), max_bytes)?;
            return Ok(Some(bytes));
        }
        if let Some(reference) = entry.reference {
            enforce_max_u64(reference.byte_length, max_bytes)?;
            return stream_body_reference(reader, &reference).await.map(Some);
        }
        if entry.byte_length == 0 {
            return Ok(Some(Vec::new()));
        }
        return Err(HistoryError::Integrity(format!(
            "body entry {body_key} has neither inlineText nor reference"
        )));
    }
    Ok(None)
}

pub async fn stream_body_reference(
    reader: &HistoryReader,
    reference: &HistoryEventBodyRef,
) -> Result<Vec<u8>> {
    let total = usize::try_from(reference.byte_length)
        .map_err(|_| HistoryError::Integrity("history body exceeds addressable memory".into()))?;
    let mut bytes = Vec::with_capacity(total);
    let mut offset = 0u64;
    while offset < reference.byte_length {
        let remaining = (reference.byte_length - offset).min(BODY_CHUNK_BYTES as u64) as u32;
        let window = reader
            .read_body(reference.clone(), offset, remaining)
            .await?;
        if window.bytes.is_empty() || window.total_length != reference.byte_length {
            return Err(HistoryError::Integrity(format!(
                "history body {} did not advance cleanly",
                reference.body_id
            )));
        }
        offset = offset
            .checked_add(window.bytes.len() as u64)
            .ok_or_else(|| HistoryError::Integrity("history body offset overflow".into()))?;
        bytes.extend_from_slice(&window.bytes);
    }
    if bytes.len() != total {
        return Err(HistoryError::Integrity(format!(
            "history body {} truncated",
            reference.body_id
        )));
    }
    Ok(bytes)
}

fn enforce_max(len: usize, max_bytes: Option<usize>) -> Result<()> {
    if let Some(limit) = max_bytes
        && len > limit
    {
        return Err(HistoryError::Integrity(format!(
            "history body {len} bytes exceeds budget {limit}"
        )));
    }
    Ok(())
}

fn enforce_max_u64(len: u64, max_bytes: Option<usize>) -> Result<()> {
    if let Some(limit) = max_bytes
        && len > limit as u64
    {
        return Err(HistoryError::Integrity(format!(
            "history body {len} bytes exceeds budget {limit}"
        )));
    }
    Ok(())
}

// The execution receipt has a fixed internal key and is never a public body.
pub(super) fn is_public_body_key(key: &str) -> bool {
    key != crate::studio::storage::tool_task::BODY_KEY
}

pub(crate) fn public_event(mut record: HistoryEventRecord) -> Result<HistoryEventRecord> {
    if !matches!(
        record.kind,
        HistoryEventKind::ToolCompleted | HistoryEventKind::ToolBackgrounded
    ) {
        return Ok(record);
    }
    let mut payload: serde_json::Value = serde_json::from_str(&record.payload_json)
        .map_err(|_| HistoryError::Integrity("invalid tool history payload".into()))?;
    if let Some(bodies) = payload
        .get_mut("bodies")
        .and_then(serde_json::Value::as_array_mut)
    {
        let count = bodies.len();
        bodies.retain(|body| {
            body["key"].as_str().is_none_or(is_public_body_key)
                && body["reference"]["bodyKey"]
                    .as_str()
                    .is_none_or(is_public_body_key)
        });
        if bodies.len() != count {
            record.payload_json = serde_json::to_string(&payload)?;
        }
    }
    Ok(record)
}
