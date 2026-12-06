//! Streams Schema 28 originals and their referenced content from the same session owner.

use crate::ChatContentRole;
use crate::resource_store::{FileResourceStore, ResourceContentRef};
use crate::{ChatClassFilter, ChatScope};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt as _;

use crate::history::{
    HistoryDemand, HistoryEventMeta, HistoryEventRecord, HistoryEventsQuery, HistoryReader,
    decode_event_envelope,
};

use super::blob_sink::{BlobChunkWriter, ContentBlobSink};
use super::types::{
    CONTENT_EXPORT_CHUNK_BYTES, ChatItemHeaderExportV4, EventSourceV4, ExportedBlobV4,
    ExportedContentV4, ExportedHistoryEventHeaderV4,
};

const EXPORT_PAGE_ROWS: u32 = 128;
const EXPORT_PAGE_BYTES: u32 = 1024 * 1024;

fn demand() -> HistoryDemand {
    HistoryDemand {
        max_rows: EXPORT_PAGE_ROWS,
        max_bytes: EXPORT_PAGE_BYTES,
    }
}

/// One typed canonical completion ready for `EventBodyV4::Completion`.
pub struct ExportedCompletionRecord {
    pub source: EventSourceV4,
    pub header: ChatItemHeaderExportV4,
    pub header_payload_fingerprint: String,
    pub atom: HistoryEventMeta,
    pub payload: ExportedBlobV4,
    pub contents_manifest: ExportedBlobV4,
}

/// One bounded ascending original-event window through a captured History position.
pub struct HistoryExportPage {
    pub through: u64,
    pub next_pivot: u64,
    pub has_more: bool,
    pub records: Vec<ExportedCompletionRecord>,
}

/// Reads originals newer than `after_history_seq`, without reconstructing completion appendSeq.
///
/// The caller retains `(through, pivot)` while `has_more`. The indexed window is ascending, so every
/// returned page preserves History order without rescanning older rows.
pub async fn export_history_originals_window<S: ContentBlobSink>(
    history: &HistoryReader,
    resources: &FileResourceStore,
    through: u64,
    pivot: u64,
    sink: &mut S,
) -> Result<HistoryExportPage> {
    let (through, entries, has_more) = history
        .events_window(
            HistoryEventsQuery::Originals {
                scope: ChatScope {
                    query_class: ChatClassFilter::All {},
                    parent_id: None,
                },
            },
            Some(through),
            Some(pivot),
            true,
            demand(),
        )
        .await?;
    let next_pivot = entries.last().map(|detail| detail.seq).unwrap_or(pivot);
    let mut records = Vec::with_capacity(entries.len());
    for detail in entries {
        records.push(export_single_original(resources, detail, sink).await?);
    }
    Ok(HistoryExportPage {
        through,
        next_pivot,
        has_more,
        records,
    })
}

async fn export_single_original<S: ContentBlobSink>(
    resources: &FileResourceStore,
    detail: HistoryEventRecord,
    sink: &mut S,
) -> Result<ExportedCompletionRecord> {
    ensure!(
        detail.original.is_some(),
        "History event {} is not a canonical original",
        detail.event_id
    );
    let envelope = decode_event_envelope(&detail)
        .with_context(|| format!("decode EventPayloadEnvelope for {}", detail.event_id))?;
    let atom = envelope.meta.clone();

    let payload = write_static_blob(
        sink,
        detail.payload_json.as_bytes(),
        Some("application/json".into()),
        "utf-8".into(),
    )
    .await?;

    let contents_manifest = stream_resource_manifest(
        resources,
        &serde_json::from_str(&detail.payload_json)?,
        sink,
    )
    .await?;

    let header = ChatItemHeaderExportV4::from_history(&detail);
    let header_payload_fingerprint =
        original_fingerprint(&header.event, &payload, &contents_manifest)?;
    let source = EventSourceV4 {
        history_event_id: Some(detail.event_id.clone()),
        history_event_seq: Some(detail.seq),
        turn_id: detail.turn_id.clone(),
        attempt_id: detail.attempt_id.clone(),
        tool_call_id: detail.call_id.clone(),
        ..EventSourceV4::default()
    };
    Ok(ExportedCompletionRecord {
        source,
        header,
        header_payload_fingerprint,
        atom,
        payload,
        contents_manifest,
    })
}

async fn stream_resource_manifest<S: ContentBlobSink>(
    resources: &FileResourceStore,
    payload: &Value,
    sink: &mut S,
) -> Result<ExportedBlobV4> {
    let mut writer = sink.begin_blob().await?;
    let mut entries = Vec::new();
    collect_resources(payload, "", &mut entries)?;
    for (json_pointer, reference) in entries {
        let blob = export_resource(resources, &reference, sink).await?;
        let role = content_role_from_pointer(&json_pointer);
        let line = serde_json::to_vec(&ExportedContentV4 {
            json_pointer,
            resource_ref: reference,
            role,
            path: blob.path,
            byte_length: blob.byte_length,
            sha256: blob.sha256,
            media_type: blob.media_type,
            encoding: blob.encoding,
        })?;
        writer.write_chunk(&line).await?;
        writer.write_chunk(b"\n").await?;
    }
    writer
        .finish(Some("application/x-ndjson".into()), "utf-8".into())
        .await
}

fn collect_resources(
    value: &Value,
    pointer: &str,
    entries: &mut Vec<(String, ResourceContentRef)>,
) -> Result<()> {
    match value {
        Value::Object(fields)
            if fields.contains_key("resourceId")
                && fields.contains_key("bytes")
                && fields.contains_key("mediaType") =>
        {
            if let Ok(reference) = serde_json::from_value::<ResourceContentRef>(value.clone()) {
                reference.to_resource_reference()?;
                entries.push((pointer.into(), reference));
            }
        }
        Value::Object(fields) => {
            for (key, child) in fields {
                let key = key.replace('~', "~0").replace('/', "~1");
                collect_resources(child, &format!("{pointer}/{key}"), entries)?;
            }
        }
        Value::Array(values) => {
            for (index, child) in values.iter().enumerate() {
                collect_resources(child, &format!("{pointer}/{index}"), entries)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn content_role_from_pointer(pointer: &str) -> Option<ChatContentRole> {
    let key = pointer.rsplit('/').next()?;
    match key {
        "text" if pointer == "/text" => Some(ChatContentRole::Body),
        "arguments" | "codeRef" | "patchRef" => Some(ChatContentRole::ToolArguments),
        "result" | "outputRef" => Some(ChatContentRole::ToolOutput),
        key if key.starts_with("part.outputText.") || key.starts_with("part.reasoningText.") => {
            Some(ChatContentRole::Body)
        }
        key if key.starts_with("part.summaryText.") => Some(ChatContentRole::ReasoningSummary),
        _ => None,
    }
}

async fn write_static_blob<S: ContentBlobSink>(
    sink: &mut S,
    bytes: &[u8],
    media_type: Option<String>,
    encoding: String,
) -> Result<ExportedBlobV4> {
    let mut writer = sink.begin_blob().await?;
    for chunk in bytes.chunks(CONTENT_EXPORT_CHUNK_BYTES as usize) {
        writer.write_chunk(chunk).await?;
    }
    writer.finish(media_type, encoding).await
}

fn original_fingerprint(
    header: &ExportedHistoryEventHeaderV4,
    payload: &ExportedBlobV4,
    contents_manifest: &ExportedBlobV4,
) -> Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(serde_json::to_vec(header)?);
    hasher.update(payload.sha256.as_bytes());
    hasher.update(contents_manifest.sha256.as_bytes());
    Ok(hex::encode(hasher.finalize()))
}

/// Verifies the file by reference before streaming the opened handle to the export sink.
async fn export_resource<S: ContentBlobSink>(
    resources: &FileResourceStore,
    reference: &ResourceContentRef,
    sink: &mut S,
) -> Result<ExportedBlobV4> {
    let file = resources
        .verified_file(
            reference.to_resource_reference()?,
            tokio_util::sync::CancellationToken::new(),
        )
        .await?;
    let mut file = tokio::fs::File::from_std(file).take(reference.bytes);
    let mut writer = sink.begin_blob().await?;
    let mut utf8 = Utf8StreamValidator::default();
    let mut buffer = vec![0; CONTENT_EXPORT_CHUNK_BYTES as usize];
    loop {
        let count = file.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        utf8.push(&buffer[..count]);
        writer.write_chunk(&buffer[..count]).await?;
    }
    ensure!(file.limit() == 0, "resource was truncated during export");
    let blob = writer
        .finish(Some(reference.media_type.clone()), utf8.finish().into())
        .await?;
    ensure!(
        reference
            .resource_id
            .strip_prefix(crate::resource_store::RESOURCE_ID_PREFIX)
            == Some(&blob.sha256),
        "resource content changed during export"
    );
    Ok(blob)
}

/// Incremental UTF-8 validator across arbitrary History body window splits.
#[derive(Default)]
struct Utf8StreamValidator {
    pending: [u8; 4],
    pending_len: usize,
    valid: bool,
    initialized: bool,
}

impl Utf8StreamValidator {
    fn push(&mut self, chunk: &[u8]) {
        if !self.initialized {
            self.valid = true;
            self.initialized = true;
        }
        if !self.valid || chunk.is_empty() {
            return;
        }
        let mut slice = chunk;
        while self.pending_len > 0 {
            let Some((&byte, rest)) = slice.split_first() else {
                return;
            };
            self.pending[self.pending_len] = byte;
            self.pending_len += 1;
            slice = rest;
            match std::str::from_utf8(&self.pending[..self.pending_len]) {
                Ok(_) => self.pending_len = 0,
                Err(error) if error.error_len().is_none() => {}
                Err(_) => {
                    self.valid = false;
                    return;
                }
            }
        }
        if slice.is_empty() {
            return;
        }
        match std::str::from_utf8(slice) {
            Ok(_) => {}
            Err(error) if error.error_len().is_some() => self.valid = false,
            Err(error) => {
                let remainder = &slice[error.valid_up_to()..];
                if remainder.len() <= 3 {
                    self.pending[..remainder.len()].copy_from_slice(remainder);
                    self.pending_len = remainder.len();
                } else {
                    self.valid = false;
                }
            }
        }
    }

    fn finish(self) -> &'static str {
        if !self.initialized || (self.valid && self.pending_len == 0) {
            "utf-8"
        } else {
            "binary"
        }
    }
}
