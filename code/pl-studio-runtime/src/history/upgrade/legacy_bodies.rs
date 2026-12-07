//! Frozen body types and SQL used exclusively by pre-28 migration stages.

use std::sync::Arc;

use sea_orm::{ConnectionTrait, QueryResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ThreadTextChannel;
use crate::history::{
    EventDisplayHead, HistoryDelivery, HistoryEntityKind, HistoryEntityState, HistoryError,
    HistorySingleVisibility, HistoryToolIdentity, HistoryWaitIntentHead, Result,
    db::{number, statement},
};

pub(in crate::history) const BODY_CHUNK_BYTES: usize = 64 * 1024;
pub(in crate::history) const HEAD_MAX_BYTES: usize = 16 * 1024;
pub(in crate::history) const INLINE_BODY_MAX_BYTES: usize = 16 * 1024;
pub(in crate::history) const INLINE_EVENT_MAX_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HistoryWaitHead {
    Inline {
        presentation: crate::ThreadWaitPresentation,
    },
    Deferred {
        intent: HistoryWaitIntentHead,
        state: crate::ThreadWaitState,
        messages_ready: Option<bool>,
        presentation: HistoryEventBodyRef,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEventMeta {
    pub entity_id: String,
    pub entity_kind: HistoryEntityKind,
    pub delivery: HistoryDelivery,
    pub state: HistoryEntityState,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub text_channel: Option<ThreadTextChannel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_recovery: Option<crate::ModelRecoveryNotice>,
    pub single_visibility: Option<HistorySingleVisibility>,
    pub presentation_contract: Option<String>,
    pub source_order: Option<u64>,
    pub content_present: Option<bool>,
    pub wait: Option<HistoryWaitHead>,
    pub tool: Option<HistoryToolIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryBodyManifestEntry {
    pub key: String,
    pub role: String,
    pub byte_length: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<HistoryEventBodyRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryEventBodyRef {
    pub database_id: String,
    pub owner_event_id: String,
    pub body_key: String,
    pub body_id: String,
    pub byte_start: u64,
    pub byte_length: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HistoryBodyRole {
    CanonicalPayload,
    CanonicalMetadata,
    Body,
    ReasoningSummary,
    ToolArguments,
    ToolOutput,
    Attachment,
    WaitPresentation,
    Other { name: String },
}

impl HistoryBodyRole {
    pub fn as_str(&self) -> &str {
        match self {
            Self::CanonicalPayload => "canonical_payload",
            Self::CanonicalMetadata => "canonical_metadata",
            Self::Body => "body",
            Self::ReasoningSummary => "reasoning_summary",
            Self::ToolArguments => "tool_arguments",
            Self::ToolOutput => "tool_output",
            Self::Attachment => "attachment",
            Self::WaitPresentation => "wait_presentation",
            Self::Other { name } => name,
        }
    }

    pub fn from_string(name: String) -> Self {
        match name.as_str() {
            "canonical_payload" => Self::CanonicalPayload,
            "canonical_metadata" => Self::CanonicalMetadata,
            "body" => Self::Body,
            "reasoning_summary" => Self::ReasoningSummary,
            "tool_arguments" => Self::ToolArguments,
            "tool_output" => Self::ToolOutput,
            "attachment" => Self::Attachment,
            "wait_presentation" => Self::WaitPresentation,
            _ => Self::Other { name },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryBody {
    pub body_id: String,
    pub body_key: String,
    pub role: HistoryBodyRole,
    pub media_type: Option<String>,
    pub bytes: Arc<[u8]>,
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
    pub content_catalog: Option<ContentCatalog>,
    #[serde(default)]
    pub bodies: Vec<HistoryBodyManifestEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_order: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ContentCatalog {
    Bodies,
    Links,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::history) struct Body {
    pub id: String,
    pub owner: String,
    pub ordinal: u64,
    pub key: String,
    pub role: HistoryBodyRole,
    pub length: u64,
    pub media_type: Option<String>,
    pub digest: Vec<u8>,
}

impl Body {
    pub(in crate::history) fn reference(&self, database_id: &str) -> HistoryEventBodyRef {
        HistoryEventBodyRef {
            database_id: database_id.into(),
            owner_event_id: self.owner.clone(),
            body_key: self.key.clone(),
            body_id: self.id.clone(),
            byte_start: 0,
            byte_length: self.length,
        }
    }
}

fn decode_body(row: QueryResult) -> Result<Body> {
    let role: String = row.try_get("", "role")?;
    let ordinal = u64::try_from(row.try_get::<i64>("", "ordinal")?)
        .map_err(|_| HistoryError::Integrity("negative body ordinal".into()))?;
    let length = u64::try_from(row.try_get::<i64>("", "byte_length")?)
        .map_err(|_| HistoryError::Integrity("negative body byte_length".into()))?;
    let digest: Vec<u8> = row.try_get("", "digest")?;
    if digest.len() != 32 {
        return Err(HistoryError::Integrity("invalid body digest length".into()));
    }
    Ok(Body {
        id: row.try_get("", "body_id")?,
        owner: row.try_get("", "owner_event_id")?,
        ordinal,
        key: row.try_get("", "body_key")?,
        role: HistoryBodyRole::from_string(role),
        length,
        media_type: row.try_get("", "media_type")?,
        digest,
    })
}

pub(in crate::history) async fn body(db: &impl ConnectionTrait, id: &str) -> Result<Option<Body>> {
    // Import prepares bodies before publishing their event rows.
    db.query_one_raw(statement(
        "SELECT body_id,owner_event_id,ordinal,body_key,role,byte_length,media_type,digest
         FROM history_bodies WHERE body_id=?",
        vec![id.into()],
    ))
    .await?
    .map(decode_body)
    .transpose()
}

pub(in crate::history) async fn event_sequence(
    db: &impl ConnectionTrait,
    id: &str,
) -> Result<Option<u64>> {
    db.query_one_raw(statement(
        "SELECT seq FROM history_events WHERE event_id=?",
        vec![id.into()],
    ))
    .await?
    .map(|row| {
        u64::try_from(row.try_get::<i64>("", "seq")?)
            .map_err(|_| HistoryError::Integrity("negative event sequence".into()))
    })
    .transpose()
}

pub(in crate::history) async fn bodies(
    db: &impl ConnectionTrait,
    owner: &str,
    after: Option<u64>,
    limit: usize,
) -> Result<Vec<Body>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let (filter, mut values) = if let Some(after) = after {
        (
            "owner_event_id=? AND ordinal>?",
            vec![owner.into(), number(after)?.into()],
        )
    } else {
        ("owner_event_id=?", vec![owner.into()])
    };
    values.push(number(limit as u64)?.into());
    let rows = db
        .query_all_raw(statement(
            &format!(
                "SELECT body_id,owner_event_id,ordinal,body_key,role,byte_length,media_type,digest \
                 FROM history_bodies WHERE {filter} ORDER BY ordinal ASC LIMIT ?"
            ),
            values,
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    rows.into_iter().map(decode_body).collect()
}

pub(in crate::history) async fn window(
    db: &impl ConnectionTrait,
    body: &Body,
    offset: u64,
    length: u32,
) -> Result<Vec<u8>> {
    if offset > body.length {
        return Err(HistoryError::InvalidDemand(
            "body read offset exceeds body length".into(),
        ));
    }
    let want = (body.length - offset).min(length.min(BODY_CHUNK_BYTES as u32) as u64) as usize;
    if want == 0 {
        return Ok(Vec::new());
    }
    let first_chunk = offset / BODY_CHUNK_BYTES as u64;
    let last_chunk = (offset + want as u64 - 1) / BODY_CHUNK_BYTES as u64;
    let rows = db
        .query_all_raw(statement(
            "SELECT chunk_no, data FROM history_body_chunks \
             WHERE body_id=? AND chunk_no>=? AND chunk_no<=? ORDER BY chunk_no ASC",
            vec![
                body.id.clone().into(),
                number(first_chunk)?.into(),
                number(last_chunk)?.into(),
            ],
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    let mut expected_chunk = first_chunk;
    let mut assembled = Vec::with_capacity(want);
    let mut loaded_bytes: u64 = 0;
    let mut chunk_start = (offset % BODY_CHUNK_BYTES as u64) as usize;
    for row in rows {
        let chunk_no = u64::try_from(row.try_get::<i64>("", "chunk_no")?)
            .map_err(|_| HistoryError::Integrity("negative chunk index".into()))?;
        if chunk_no != expected_chunk {
            return Err(HistoryError::Integrity(format!(
                "body {} has chunk gap before {}",
                body.id, expected_chunk
            )));
        }
        let data: Vec<u8> = row.try_get("", "data")?;
        loaded_bytes = loaded_bytes.saturating_add(data.len() as u64);
        if chunk_start >= data.len() {
            return Err(HistoryError::Integrity(format!(
                "body {} chunk {} truncated before offset",
                body.id, chunk_no
            )));
        }
        let remaining = want - assembled.len();
        let end = (chunk_start + remaining).min(data.len());
        assembled.extend_from_slice(&data[chunk_start..end]);
        chunk_start = 0;
        expected_chunk += 1;
    }
    if expected_chunk <= last_chunk || assembled.len() != want {
        return Err(HistoryError::Integrity(format!(
            "body {} truncated while reading window",
            body.id
        )));
    }
    tracing::debug!(
        target: "conversation_work",
        history_body_bytes_read = loaded_bytes,
        history_body_returned_bytes = assembled.len() as u64,
        "history body window read"
    );
    Ok(assembled)
}

async fn validate_chunk_layout(db: &impl ConnectionTrait, body: &Body) -> Result<()> {
    let chunk_size = BODY_CHUNK_BYTES as u64;
    let chunk_count = body.length.div_ceil(chunk_size);
    let final_chunk = chunk_count.saturating_sub(1);
    let final_size = body.length - final_chunk * chunk_size;
    // Range reads can end inside a chunk. Validate the complete layout before hashing the body.
    let layout = db
        .query_one_raw(statement(
            "SELECT count(*) AS chunks, coalesce(sum(length(data)),0) AS bytes,
                count(CASE WHEN chunk_no<0 OR chunk_no>=? OR typeof(data)<>'blob'
                      OR length(data)<>CASE WHEN chunk_no=? THEN ? ELSE ? END
                      THEN 1 END) AS malformed
             FROM history_body_chunks WHERE body_id=?",
            vec![
                number(chunk_count)?.into(),
                number(final_chunk)?.into(),
                number(final_size)?.into(),
                number(chunk_size)?.into(),
                body.id.clone().into(),
            ],
        ))
        .await?
        .ok_or_else(|| {
            HistoryError::Integrity("stored body chunk layout summary is missing".into())
        })?;
    // The body id and chunk number form the primary key, so count plus range
    // validates continuity without reading the BLOBs into a second buffer.
    if layout.try_get::<i64>("", "chunks")? != number(chunk_count)?
        || layout.try_get::<i64>("", "bytes")? != number(body.length)?
        || layout.try_get::<i64>("", "malformed")? != 0
    {
        return Err(HistoryError::Integrity(format!(
            "stored body chunk layout differs from body {}",
            body.id
        )));
    }
    Ok(())
}

/// Materializes one whole immutable body, checking its layout and digest in the same SQL snapshot.
pub(in crate::history) async fn read_verified_body(
    db: &impl ConnectionTrait,
    body: &Body,
) -> Result<Vec<u8>> {
    let length = usize::try_from(body.length)
        .map_err(|_| HistoryError::Integrity("history body exceeds addressable memory".into()))?;
    validate_chunk_layout(db, body).await?;
    let mut bytes = Vec::new();
    while bytes.len() < length {
        let chunk = window(db, body, bytes.len() as u64, BODY_CHUNK_BYTES as u32).await?;
        if chunk.is_empty() {
            return Err(HistoryError::Integrity("history body stopped early".into()));
        }
        bytes.try_reserve(chunk.len()).map_err(|error| {
            HistoryError::Integrity(format!("cannot allocate stored history body: {error}"))
        })?;
        bytes.extend_from_slice(&chunk);
    }
    if Sha256::digest(&bytes).as_slice() != body.digest.as_slice() {
        return Err(HistoryError::Integrity(
            "stored body digest mismatch".into(),
        ));
    }
    Ok(bytes)
}

pub(in crate::history) async fn insert_body_header(
    db: &impl ConnectionTrait,
    body: &Body,
) -> Result<()> {
    db.execute_raw(statement(
        "INSERT INTO history_bodies(body_id,owner_event_id,ordinal,body_key,role,byte_length,media_type,digest) \
         VALUES(?,?,?,?,?,?,?,?)",
        vec![
            body.id.clone().into(),
            body.owner.clone().into(),
            number(body.ordinal)?.into(),
            body.key.clone().into(),
            body.role.as_str().to_owned().into(),
            number(body.length)?.into(),
            body.media_type.clone().into(),
            body.digest.clone().into(),
        ],
    ))
    .await
    ?;
    tracing::debug!(target: "conversation_work", history_sql_write = 1u64, "history SQL body header write completed");
    Ok(())
}
