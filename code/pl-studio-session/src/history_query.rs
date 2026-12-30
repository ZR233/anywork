//! Session-scoped History page and body queries. The caller supplies the authorized target
//! and lazy readers so validation still precedes opening any History or resource handle.

use any_agent::context::ResourceReference;
use anyhow::{Context, Result, bail};
use base64::Engine;
use pl_protocol::AgentId;
use pl_studio_protocol::{
    AgentSessionBodyPreview, AgentSessionBodySlice, AgentSessionEntry, AgentSessionPage,
    AgentSessionReadOrder, AgentSessionWorkRange,
};
use pl_studio_storage::{
    history::{
        self, HistoryBusinessRowHead, HistoryEntityState, HistoryEventKind, HistoryEventRecord,
        HistoryReader, HistorySessionWindowFilter, HistoryTimelineRole, decode_event_envelope,
        event::decode_business_head_from_record,
    },
    resource_store::FileResourceStore,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::future::Future;

const PAGE_BYTE_BUDGET: usize = 64 * 1024;
const DEFAULT_BOUNDARY_MAX_CHARS: usize = 4_000;
const DEFAULT_WORK_OR_HIDDEN_MAX_CHARS: usize = 800;
const MIN_MAX_CHARS_PER_ITEM: usize = 64;
const MAX_MAX_CHARS_PER_ITEM: usize = 16_000;
const DEFAULT_SLICE_MAX_BYTES: u32 = 8_192;
pub const MAX_SLICE_MAX_BYTES: u32 = 32_768;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Order {
    Ascending,
    #[default]
    Descending,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionInput {
    /// Target agentId (self or a descendant). Omit to read the caller's own session history.
    #[serde(default)]
    pub target: Option<String>,
    /// Read only a saved evaluation for an explicitly authorized direct Native child.
    #[serde(default)]
    pub evaluation_only: bool,
    /// Exact frozen terminal report reference; mutually exclusive with ordinary history filters.
    #[serde(default)]
    pub report_ref: Option<String>,
    /// Opaque pagination cursor from a previous page; freezes watermark and filters.
    #[serde(default)]
    pub cursor: Option<String>,
    /// Maximum items per page (1..=50, default 15).
    #[serde(default = "page_size")]
    pub limit: usize,
    /// Item order: descending (default, latest first) or ascending.
    #[serde(default)]
    pub order: Order,
    /// Include folded work-process events (tool calls, reasoning, compaction, subagents); default false.
    #[serde(default)]
    pub include_work: bool,
    /// Include hidden internal events (turn lifecycle, usage, parent_report_recorded); default false.
    #[serde(default)]
    pub include_hidden: bool,
    /// Filter to events belonging to one Turn ID.
    #[serde(default)]
    pub turn_id: Option<String>,
    /// Filter to events belonging to one tool call ID (automatically includes work events).
    #[serde(default)]
    pub call_id: Option<String>,
    /// Exclusive lower sequence bound (`seq > afterSeq`), e.g. from `workAfter.afterSeq`.
    #[serde(default)]
    pub after_seq: Option<u64>,
    /// Exclusive upper sequence bound (`seq < beforeSeq`), e.g. from `workAfter.beforeSeq`.
    #[serde(default)]
    pub before_seq: Option<u64>,
    /// Maximum preview characters per item in list mode (64..=16000; default boundary=4000, work/hidden=800).
    #[serde(default)]
    pub max_chars_per_item: Option<usize>,
    /// Read one event's full body (or slice) by eventId instead of listing pages.
    #[serde(default)]
    pub event_id: Option<String>,
    /// Body key to read when `eventId` is set (e.g. "text", "result", "arguments", "deliveryRef"); optional.
    #[serde(default)]
    pub body_key: Option<String>,
    /// UTF-8 byte offset when reading an `eventId` body slice (default 0).
    #[serde(default)]
    pub offset: Option<u64>,
    /// Maximum UTF-8 bytes to return when reading an `eventId` body slice (1..=32768, default 8192).
    #[serde(default)]
    pub max_bytes: Option<u32>,
}

fn page_size() -> usize {
    15
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cursor {
    database_id: Option<String>,
    version: u32,
    target: String,
    through: u64,
    order: Order,
    include_work: bool,
    include_hidden: bool,
    #[serde(default)]
    turn_id: Option<String>,
    #[serde(default)]
    call_id: Option<String>,
    #[serde(default)]
    after_seq: Option<u64>,
    #[serde(default)]
    before_seq: Option<u64>,
    anchor: u64,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum SessionQueryResult {
    Page(AgentSessionPage),
    Slice(AgentSessionBodySlice),
    Report(SessionReport),
    Evaluation(SessionEvaluation),
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEvaluation {
    pub agent_id: AgentId,
    pub evaluation: Option<pl_studio_protocol::AgentEvaluation>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReport {
    pub report_ref: String,
    pub status: ReportStatus,
    pub summary: Option<String>,
    pub offset: u64,
    pub total_bytes: u64,
    pub next_offset: Option<u64>,
    pub truncated: bool,
    pub content: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    Available,
    Incomplete,
    Unavailable,
}

pub fn validate_evaluation_input(input: &SessionInput) -> Result<()> {
    anyhow::ensure!(
        input.target.is_some(),
        "evaluationOnly requires an explicit child target"
    );
    anyhow::ensure!(
        input.report_ref.is_none()
            && input.cursor.is_none()
            && input.limit == page_size()
            && input.order == Order::default()
            && !input.include_work
            && !input.include_hidden
            && input.turn_id.is_none()
            && input.call_id.is_none()
            && input.after_seq.is_none()
            && input.before_seq.is_none()
            && input.max_chars_per_item.is_none()
            && input.event_id.is_none()
            && input.body_key.is_none()
            && input.offset.is_none()
            && input.max_bytes.is_none(),
        "evaluationOnly cannot be combined with report or history filters"
    );
    Ok(())
}

/// Validates the mutually exclusive report-query fields and returns exact identity and slice bounds.
pub fn validate_report_input(input: &SessionInput) -> Result<(String, u64, u32)> {
    anyhow::ensure!(
        !input.evaluation_only
            && input.limit == page_size()
            && input.order == Order::default()
            && input.cursor.is_none()
            && input.turn_id.is_none()
            && input.call_id.is_none()
            && input.after_seq.is_none()
            && input.before_seq.is_none()
            && !input.include_work
            && !input.include_hidden
            && input.event_id.is_none()
            && input.body_key.is_none()
            && input.max_chars_per_item.is_none(),
        "reportRef cannot be combined with session history filters"
    );
    let report_ref = input.report_ref.clone().context("reportRef is required")?;
    anyhow::ensure!(!report_ref.trim().is_empty(), "reportRef must not be empty");
    let offset = input.offset.unwrap_or(0);
    let max_bytes = input.max_bytes.unwrap_or(DEFAULT_SLICE_MAX_BYTES);
    anyhow::ensure!(
        (1..=MAX_SLICE_MAX_BYTES).contains(&max_bytes),
        "maxBytes must be between 1 and {MAX_SLICE_MAX_BYTES}"
    );
    Ok((report_ref, offset, max_bytes))
}

pub fn unavailable_report(report_ref: &str, offset: u64) -> SessionReport {
    SessionReport {
        report_ref: report_ref.to_owned(),
        status: ReportStatus::Unavailable,
        summary: None,
        offset,
        total_bytes: 0,
        next_offset: None,
        truncated: false,
        content: String::new(),
    }
}

pub fn report_from_frozen_context(
    report_ref: &str,
    header: &str,
    body: &str,
    state: crate::native_report::ReportContent,
    offset: u64,
    max_bytes: u32,
) -> Result<SessionReport> {
    anyhow::ensure!(
        (1..=MAX_SLICE_MAX_BYTES).contains(&max_bytes),
        "maxBytes must be between 1 and {MAX_SLICE_MAX_BYTES}"
    );
    let summary: String = header
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(512)
        .collect();
    let content = utf8_slice(body, offset, max_bytes as usize)?;
    let next = offset + content.len() as u64;
    let more = next < body.len() as u64;
    let incomplete = state == crate::native_report::ReportContent::Incomplete;
    Ok(SessionReport {
        report_ref: report_ref.to_owned(),
        status: if incomplete {
            ReportStatus::Incomplete
        } else {
            ReportStatus::Available
        },
        summary: (!summary.is_empty()).then_some(summary),
        offset,
        total_bytes: body.len() as u64,
        next_offset: more.then_some(next),
        truncated: incomplete || more,
        content,
    })
}

enum BodySource {
    Inline(String),
    External(ResourceReference),
}

struct BodySlot {
    key: String,
    source: BodySource,
}

/// Run a page or body-slice query for a target that the host has already resolved and authorized.
pub async fn read_history<F>(
    input: SessionInput,
    resolved_thread: &str,
    agent_id: AgentId,
    path: Vec<AgentId>,
    open_reader: impl FnOnce() -> F + Send,
    resources: impl FnOnce() -> Result<FileResourceStore> + Send,
) -> Result<SessionQueryResult>
where
    F: Future<Output = Result<HistoryReader>> + Send,
{
    if let Some(event_id) = input.event_id {
        anyhow::ensure!(
            input.cursor.is_none()
                && input.turn_id.is_none()
                && input.call_id.is_none()
                && input.after_seq.is_none()
                && input.before_seq.is_none()
                && !input.include_work
                && !input.include_hidden
                && input.max_chars_per_item.is_none(),
            "eventId body slice cannot be combined with list filters or cursor"
        );
        anyhow::ensure!(!event_id.is_empty(), "empty event identity");
        let offset = input.offset.unwrap_or(0);
        let max_bytes = input.max_bytes.unwrap_or(DEFAULT_SLICE_MAX_BYTES);
        anyhow::ensure!(
            (1..=MAX_SLICE_MAX_BYTES).contains(&max_bytes),
            "maxBytes must be between 1 and {MAX_SLICE_MAX_BYTES}"
        );
        let reader = open_reader().await?;
        let record = reader.read_event_public(event_id.clone()).await;
        reader.close().await;
        let record = record?;
        let slots = extract_body_slots(&record)?;
        if slots.is_empty() {
            bail!("event `{event_id}` has no readable body");
        }
        let available_bodies: Vec<String> = slots.iter().map(|slot| slot.key.clone()).collect();
        let selected_key = match input.body_key {
            Some(key) => {
                if !slots.iter().any(|slot| slot.key == key) {
                    bail!(
                        "body `{key}` not found on event `{event_id}`; available: {}",
                        available_bodies.join(", ")
                    );
                }
                key
            }
            None => ["text", "result", "deliveryRef"]
                .into_iter()
                .find(|preferred| slots.iter().any(|slot| slot.key == *preferred))
                .map(str::to_owned)
                .unwrap_or_else(|| slots[0].key.clone()),
        };
        let slot = slots
            .iter()
            .find(|slot| slot.key == selected_key)
            .expect("validated body slot exists");
        let resources = resources()?;
        let (actual_offset, byte_length, total_bytes, has_more, next_offset, content) =
            read_body_slot_slice(&resources, slot, offset, max_bytes).await?;
        return Ok(SessionQueryResult::Slice(AgentSessionBodySlice {
            agent_id,
            event_id,
            body_key: selected_key,
            offset: actual_offset,
            byte_length,
            total_bytes,
            has_more,
            next_offset,
            available_bodies,
            content,
        }));
    }

    anyhow::ensure!(
        input.body_key.is_none() && input.offset.is_none() && input.max_bytes.is_none(),
        "bodyKey, offset, and maxBytes require eventId"
    );
    if !(1..=50).contains(&input.limit) {
        bail!("session limit must be between 1 and 50");
    }
    if let Some(max_chars) = input.max_chars_per_item {
        anyhow::ensure!(
            (MIN_MAX_CHARS_PER_ITEM..=MAX_MAX_CHARS_PER_ITEM).contains(&max_chars),
            "maxCharsPerItem must be between {MIN_MAX_CHARS_PER_ITEM} and {MAX_MAX_CHARS_PER_ITEM}"
        );
    }
    if input.before_seq == Some(0) {
        bail!("beforeSeq must be positive");
    }
    if let (Some(after), Some(before)) = (input.after_seq, input.before_seq)
        && after >= before
    {
        bail!("afterSeq must be less than beforeSeq");
    }

    let effective_include_work = input.include_work || input.call_id.is_some();
    let cursor = input
        .cursor
        .as_ref()
        .map(|value| {
            let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value)?;
            Ok::<Cursor, anyhow::Error>(serde_json::from_slice(&bytes)?)
        })
        .transpose()?;
    if let Some(cursor) = &cursor
        && (cursor.version != 5
            || cursor.target != resolved_thread
            || cursor.order != input.order
            || cursor.include_work != effective_include_work
            || cursor.include_hidden != input.include_hidden
            || cursor.turn_id != input.turn_id
            || cursor.call_id != input.call_id
            || cursor.after_seq != input.after_seq
            || cursor.before_seq != input.before_seq)
    {
        bail!("session cursor does not belong to this query");
    }

    let reader = open_reader().await?;
    let database_id = Some(reader.database_id().to_owned());
    if cursor
        .as_ref()
        .is_some_and(|cursor| cursor.database_id != database_id)
    {
        reader.close().await;
        bail!("session cursor belongs to another history database");
    }

    let filter = HistorySessionWindowFilter {
        include_boundary: true,
        include_work: effective_include_work,
        include_hidden: input.include_hidden,
        turn_id: input.turn_id.clone(),
        call_id: input.call_id.clone(),
        after_seq: input.after_seq,
        before_seq: input.before_seq,
    };
    let window = reader
        .session_window(
            filter,
            cursor.as_ref().map(|c| c.through),
            cursor.as_ref().map(|c| c.anchor),
            input.order == Order::Ascending,
            input.limit,
        )
        .await;
    reader.close().await;
    let window = window?;

    let resources = resources()?;
    let mut projected = Vec::with_capacity(window.items.len());
    for item in &window.items {
        let default_chars = match item.record.timeline_role {
            HistoryTimelineRole::Boundary => DEFAULT_BOUNDARY_MAX_CHARS,
            HistoryTimelineRole::Work | HistoryTimelineRole::Hidden => {
                DEFAULT_WORK_OR_HIDDEN_MAX_CHARS
            }
        };
        let max_chars = input.max_chars_per_item.unwrap_or(default_chars);
        let work_after =
            item.work_after
                .map(|(after_seq, before_seq, count)| AgentSessionWorkRange {
                    after_seq,
                    before_seq,
                    count,
                });
        projected.push(project_entry(&resources, &item.record, work_after, max_chars).await);
    }

    let order = match input.order {
        Order::Ascending => AgentSessionReadOrder::Ascending,
        Order::Descending => AgentSessionReadOrder::Descending,
    };
    let work_before_oldest = window
        .work_before_oldest
        .map(|(after_seq, before_seq, count)| AgentSessionWorkRange {
            after_seq,
            before_seq,
            count,
        });

    let mut items = Vec::with_capacity(projected.len());
    let mut truncated_by_budget = false;
    for entry in projected {
        items.push(entry);
        let probe = AgentSessionPage {
            agent_id: agent_id.clone(),
            path: path.clone(),
            history_through_seq: window.through,
            order,
            include_work: effective_include_work,
            include_hidden: input.include_hidden,
            items: items.clone(),
            work_before_oldest: work_before_oldest.clone(),
            has_more: true,
            next_cursor: Some(String::new()),
        };
        if serde_json::to_vec(&probe)?.len() > PAGE_BYTE_BUDGET {
            if items.len() == 1 {
                let single = items.last_mut().expect("single item");
                shrink_oversized_entry(single);
                let retry_probe = AgentSessionPage {
                    agent_id: agent_id.clone(),
                    path: path.clone(),
                    history_through_seq: window.through,
                    order,
                    include_work: effective_include_work,
                    include_hidden: input.include_hidden,
                    items: vec![single.clone()],
                    work_before_oldest: work_before_oldest.clone(),
                    has_more: true,
                    next_cursor: Some(String::new()),
                };
                if serde_json::to_vec(&retry_probe)?.len() > PAGE_BYTE_BUDGET {
                    single.data = None;
                    single.truncated = Some(true);
                }
            } else {
                items.pop();
                truncated_by_budget = true;
                break;
            }
        }
    }

    let has_more = window.has_more || truncated_by_budget;
    let next_cursor = if has_more {
        let anchor = items
            .last()
            .context("session continuation has no anchor")?
            .seq;
        Some(
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&Cursor {
                version: 5,
                database_id,
                target: resolved_thread.to_owned(),
                through: window.through,
                order: input.order,
                include_work: effective_include_work,
                include_hidden: input.include_hidden,
                turn_id: input.turn_id,
                call_id: input.call_id,
                after_seq: input.after_seq,
                before_seq: input.before_seq,
                anchor,
            })?),
        )
    } else {
        None
    };

    Ok(SessionQueryResult::Page(AgentSessionPage {
        agent_id,
        path,
        history_through_seq: window.through,
        order,
        include_work: effective_include_work,
        include_hidden: input.include_hidden,
        items,
        work_before_oldest: if has_more && input.order == Order::Descending {
            None
        } else {
            work_before_oldest
        },
        has_more,
        next_cursor,
    }))
}

fn utf8_slice(text: &str, offset: u64, max_bytes: usize) -> Result<String> {
    let offset = usize::try_from(offset).context("report offset exceeds platform range")?;
    anyhow::ensure!(
        offset <= text.len() && text.is_char_boundary(offset),
        "report offset is not a UTF-8 boundary"
    );
    let mut end = offset.saturating_add(max_bytes).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    anyhow::ensure!(
        end > offset || offset == text.len(),
        "maxBytes is too small to include the next UTF-8 character"
    );
    Ok(text[offset..end].to_owned())
}

fn parse_resource_ref(value: &Value) -> Option<ResourceReference> {
    value
        .as_object()
        .is_some_and(|fields| {
            fields.contains_key("resourceId")
                && (fields.contains_key("bytes") || fields.contains_key("mediaType"))
        })
        .then(|| serde_json::from_value::<ResourceReference>(value.clone()).ok())
        .flatten()
}

fn push_value_slot(slots: &mut Vec<BodySlot>, key: &str, value: &Value) {
    if matches!(key, "receiptRef" | "bodies" | "contentCatalog" | "dataRef")
        || slots.iter().any(|slot| slot.key == key)
    {
        return;
    }
    if let Some(text) = value.as_str() {
        slots.push(BodySlot {
            key: key.to_owned(),
            source: BodySource::Inline(text.to_owned()),
        });
    } else if let Some(reference) = parse_resource_ref(value) {
        slots.push(BodySlot {
            key: key.to_owned(),
            source: BodySource::External(reference),
        });
    }
}

fn collect_object_slots(
    slots: &mut Vec<BodySlot>,
    map: &Map<String, Value>,
    preferred_order: &[&str],
    skip_keys: &[&str],
) {
    for key in preferred_order {
        if let Some(value) = map.get(*key) {
            push_value_slot(slots, key, value);
        }
    }
    for (key, value) in map {
        if skip_keys.contains(&key.as_str()) {
            continue;
        }
        if key == "content"
            && let Some(inner) = value.as_object()
        {
            for (sub_key, sub_val) in inner {
                push_value_slot(slots, sub_key, sub_val);
            }
            continue;
        }
        push_value_slot(slots, key, value);
    }
}

fn extract_body_slots(record: &HistoryEventRecord) -> Result<Vec<BodySlot>> {
    let mut slots = Vec::new();
    match record.payload_schema.as_str() {
        history::EVENT_SCHEMA => {
            let envelope = decode_event_envelope(record)?;
            collect_object_slots(
                &mut slots,
                &envelope.fields,
                &[
                    "text",
                    "arguments",
                    "result",
                    "error",
                    "command",
                    "stdoutRef",
                    "stderrRef",
                    "patchRef",
                    "codeRef",
                    "outputRef",
                    "contentRef",
                    "toolDataRef",
                    "caption",
                    "resource",
                    "modelRecoveryFailureRef",
                ],
                &["receiptRef", "bodies", "contentCatalog", "dataRef"],
            );
        }
        "anywork.business/1" => {
            let value: Value = serde_json::from_str(&record.payload_json)?;
            if let Some(map) = value.as_object() {
                collect_object_slots(
                    &mut slots,
                    map,
                    &["deliveryRef", "resource", "captureRepair"],
                    &["type", "data", "receiptRef"],
                );
            }
        }
        "anywork.turn/1" | "anywork.source/1" | "anywork.cost/1" | "anywork.accounting/1" => {
            let value: Value = serde_json::from_str(&record.payload_json)?;
            if let Some(content) = value.get("content").and_then(Value::as_object) {
                for (key, val) in content {
                    push_value_slot(&mut slots, key, val);
                }
            }
        }
        other => bail!("unsupported payload schema: {other}"),
    }
    Ok(slots)
}

async fn read_body_slot_slice(
    resources: &FileResourceStore,
    slot: &BodySlot,
    offset: u64,
    max_bytes: u32,
) -> Result<(u64, u64, u64, bool, Option<u64>, String)> {
    match &slot.source {
        BodySource::Inline(text) => {
            let total_bytes = text.len() as u64;
            anyhow::ensure!(offset <= total_bytes, "body read offset exceeds length");
            let mut start = offset as usize;
            while start > 0 && !text.is_char_boundary(start) {
                start -= 1;
            }
            let mut end = start.saturating_add(max_bytes as usize).min(text.len());
            while end > start && !text.is_char_boundary(end) {
                end -= 1;
            }
            if end == start && start < text.len() {
                end = start + 1;
                while end < text.len() && !text.is_char_boundary(end) {
                    end += 1;
                }
            }
            let slice = text[start..end].to_owned();
            let byte_length = slice.len() as u64;
            let next_pos = (start + slice.len()) as u64;
            let has_more = next_pos < total_bytes;
            Ok((
                start as u64,
                byte_length,
                total_bytes,
                has_more,
                has_more.then_some(next_pos),
                slice,
            ))
        }
        BodySource::External(reference) => {
            let total_bytes = reference.byte_len();
            anyhow::ensure!(offset <= total_bytes, "body read offset exceeds length");
            let window = resources
                .read_range(reference, offset, max_bytes as usize)
                .await?;
            let content = if let Some(text) = window.text {
                text
            } else if let Some(b64) = window.bytes_base64 {
                let bytes = base64::engine::general_purpose::STANDARD.decode(b64)?;
                String::from_utf8(bytes).with_context(|| {
                    format!(
                        "body `{}` is not UTF-8 text (mediaType={})",
                        slot.key,
                        reference.media_type()
                    )
                })?
            } else {
                String::new()
            };
            let byte_length = content.len() as u64;
            let has_more = !window.eof;
            let next_offset = has_more.then_some(window.offset + byte_length);
            Ok((
                window.offset,
                byte_length,
                total_bytes,
                has_more,
                next_offset,
                content,
            ))
        }
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_owned(), false);
    }
    let truncated: String = text.chars().take(max_chars).collect();
    (truncated, true)
}

fn shrink_oversized_entry(entry: &mut AgentSessionEntry) {
    if let Some(text) = &entry.text {
        let (short, cut) = truncate_chars(text, 2_000);
        if cut {
            entry.text = Some(short);
            entry.truncated = Some(true);
        }
    }
    for body in &mut entry.bodies {
        if let Some(preview) = &body.preview {
            let (short, cut) = truncate_chars(preview, 256);
            if cut {
                body.preview = Some(short);
                body.truncated = true;
            }
        }
    }
}

fn format_entity_state(state: &HistoryEntityState) -> String {
    match state {
        HistoryEntityState::Unknown => "unknown".to_owned(),
        HistoryEntityState::KnownActive { status } => format!("{status:?}").to_lowercase(),
        HistoryEntityState::KnownTerminal { outcome } => format!("{outcome:?}").to_lowercase(),
    }
}

async fn preview_body_slot(
    resources: &FileResourceStore,
    slot: &BodySlot,
    max_chars: usize,
    allow_external_head_read: bool,
) -> (Option<String>, bool, u64, Option<String>) {
    match &slot.source {
        BodySource::Inline(text) => {
            let (preview, cut) = truncate_chars(text, max_chars);
            (
                Some(preview),
                cut,
                text.len() as u64,
                Some("text/plain".to_owned()),
            )
        }
        BodySource::External(reference) => {
            let total_bytes = reference.byte_len();
            let media_type = Some(reference.media_type().to_owned());
            if allow_external_head_read {
                let budget = (max_chars.saturating_mul(4))
                    .min(MAX_SLICE_MAX_BYTES as usize)
                    .max(64) as u32;
                if let Ok((_, _, _, has_more, _, content)) =
                    read_body_slot_slice(resources, slot, 0, budget).await
                {
                    let (preview, cut) = truncate_chars(&content, max_chars);
                    return (Some(preview), cut || has_more, total_bytes, media_type);
                }
            }
            (None, total_bytes > 0, total_bytes, media_type)
        }
    }
}

async fn project_entry(
    resources: &FileResourceStore,
    record: &HistoryEventRecord,
    work_after: Option<AgentSessionWorkRange>,
    max_chars: usize,
) -> AgentSessionEntry {
    let at = record.occurred_at.unwrap_or(record.recorded_at);
    let mut entry = AgentSessionEntry {
        seq: record.seq,
        event_id: record.event_id.clone(),
        turn_id: record.turn_id.clone(),
        call_id: record.call_id.clone(),
        role: record.timeline_role,
        kind: record.kind.as_str().to_owned(),
        channel: None,
        tool_name: record.tool_name.clone(),
        status: None,
        at,
        text: None,
        truncated: None,
        total_bytes: None,
        body_key: None,
        data: None,
        bodies: Vec::new(),
        work_after,
        malformed: None,
    };

    match record.payload_schema.as_str() {
        history::EVENT_SCHEMA => {
            let envelope = match decode_event_envelope(record) {
                Ok(envelope) => envelope,
                Err(error) => {
                    entry.malformed = Some(format!("invalid event envelope: {error}"));
                    return entry;
                }
            };
            entry.channel = envelope.meta.text_channel;
            if entry.tool_name.is_none() {
                entry.tool_name = envelope.meta.tool.as_ref().map(|tool| tool.name.clone());
            }
            entry.status = Some(format_entity_state(&envelope.meta.state));

            let slots = match extract_body_slots(record) {
                Ok(slots) => slots,
                Err(error) => {
                    entry.malformed = Some(format!("invalid event bodies: {error}"));
                    return entry;
                }
            };

            let is_primary_text_event =
                matches!(envelope.item_type.as_str(), "text" | "thinking" | "plan")
                    || matches!(
                        record.kind,
                        HistoryEventKind::InputAccepted
                            | HistoryEventKind::TextCompleted
                            | HistoryEventKind::ReasoningCompleted
                            | HistoryEventKind::PlanResolved
                            | HistoryEventKind::InboxMessageReceived
                    );

            if is_primary_text_event && !slots.is_empty() {
                let primary_key = if slots.iter().any(|slot| slot.key == "text") {
                    "text"
                } else {
                    slots[0].key.as_str()
                };
                if let Some(primary) = slots.iter().find(|slot| slot.key == primary_key) {
                    let allow_ext = record.timeline_role == HistoryTimelineRole::Boundary;
                    let (preview, cut, total_bytes, _) =
                        preview_body_slot(resources, primary, max_chars, allow_ext).await;
                    entry.text = preview;
                    if cut {
                        entry.truncated = Some(true);
                        entry.total_bytes = Some(total_bytes);
                        entry.body_key = Some(primary.key.clone());
                    }
                }
                for slot in &slots {
                    if slot.key == primary_key {
                        continue;
                    }
                    let (preview, cut, total_bytes, media_type) =
                        preview_body_slot(resources, slot, max_chars, false).await;
                    entry.bodies.push(AgentSessionBodyPreview {
                        key: slot.key.clone(),
                        total_bytes,
                        truncated: cut,
                        preview,
                        media_type,
                    });
                }
            } else {
                for slot in &slots {
                    let (preview, cut, total_bytes, media_type) =
                        preview_body_slot(resources, slot, max_chars, false).await;
                    entry.bodies.push(AgentSessionBodyPreview {
                        key: slot.key.clone(),
                        total_bytes,
                        truncated: cut,
                        preview,
                        media_type,
                    });
                }
                if matches!(
                    record.kind,
                    HistoryEventKind::ConnectionDisconnected
                        | HistoryEventKind::ConnectionReconnected
                        | HistoryEventKind::CompactionCompleted
                        | HistoryEventKind::AgentCompleted
                ) && !envelope.data.is_null()
                {
                    entry.data = Some(envelope.data);
                }
            }
        }
        "anywork.turn/1" | "anywork.source/1" | "anywork.cost/1" | "anywork.accounting/1" => {
            match decode_business_head_from_record(record) {
                Ok(head) => {
                    if let HistoryBusinessRowHead::Turn(turn) = &head {
                        entry.status = Some(format!("{:?}", turn.state).to_lowercase());
                    }
                    entry.data = serde_json::to_value(head).ok();
                }
                Err(error) => {
                    entry.malformed = Some(format!("invalid business head: {error}"));
                }
            }
            if let Ok(slots) = extract_body_slots(record) {
                for slot in &slots {
                    let (preview, cut, total_bytes, media_type) =
                        preview_body_slot(resources, slot, max_chars, false).await;
                    entry.bodies.push(AgentSessionBodyPreview {
                        key: slot.key.clone(),
                        total_bytes,
                        truncated: cut,
                        preview,
                        media_type,
                    });
                }
            }
        }
        "anywork.business/1" => {
            if let Ok(value) = serde_json::from_str::<Value>(&record.payload_json) {
                if let Some(fact_type) = value.get("type").and_then(Value::as_str) {
                    entry.kind = fact_type.to_owned();
                }
                if let Some(data) = value.get("data").filter(|v| !v.is_null()) {
                    entry.data = Some(data.clone());
                }
            }
            if let Ok(slots) = extract_body_slots(record) {
                for slot in &slots {
                    let (preview, cut, total_bytes, media_type) =
                        preview_body_slot(resources, slot, max_chars, false).await;
                    entry.bodies.push(AgentSessionBodyPreview {
                        key: slot.key.clone(),
                        total_bytes,
                        truncated: cut,
                        preview,
                        media_type,
                    });
                }
            }
        }
        other => {
            entry.malformed = Some(format!("unsupported payload schema: {other}"));
        }
    }

    entry
}

#[cfg(test)]
mod report_slice_tests {
    use super::utf8_slice;

    #[test]
    fn report_body_slices_preserve_utf8_and_reject_non_boundary_offsets() {
        let text = "A中🙂Z";
        assert_eq!(utf8_slice(text, 0, 4).unwrap(), "A中");
        assert_eq!(utf8_slice(text, 4, 4).unwrap(), "🙂");
        assert_eq!(utf8_slice(text, 8, 1).unwrap(), "Z");
        assert!(utf8_slice(text, 2, 4).is_err());
        assert_eq!(utf8_slice(text, 9, 1).unwrap(), "");
        assert!(utf8_slice(text, 10, 1).is_err());
        assert!(utf8_slice("中", 0, 1).is_err());
    }
}

#[cfg(test)]
mod report_page_tests {
    use super::*;
    use crate::native_report::ReportContent;

    #[test]
    fn incomplete_capture_stays_incomplete_even_on_last_page() -> Result<()> {
        let page = |offset| {
            report_from_frozen_context(
                "exact",
                "header",
                "甲乙",
                ReportContent::Incomplete,
                offset,
                3,
            )
        };
        let first = page(0)?;
        assert_eq!(first.content, "甲");
        assert_eq!(first.next_offset, Some(3));
        let last = page(3)?;
        assert_eq!(last.content, "乙");
        assert_eq!(last.next_offset, None);
        assert_eq!(last.status, ReportStatus::Incomplete);
        assert!(last.truncated);
        assert!(page(1).is_err());
        let missing = unavailable_report("exact", 3);
        assert_eq!(missing.status, ReportStatus::Unavailable);
        assert_eq!(missing.report_ref, "exact");
        assert_eq!(missing.offset, 3);
        assert!(missing.content.is_empty());
        Ok(())
    }
}
