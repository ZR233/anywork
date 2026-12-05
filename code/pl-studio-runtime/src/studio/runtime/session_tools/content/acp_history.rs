//! Bot history projection over the resident ACP owner. Tokens hold boundaries,
//! not observer handles or a second copy of the transcript.

use super::{
    BodyRef, ChatScope, ReadDemand, ReadInput, StudioRuntime, acp, decode, encode, output,
};
use crate::timeline::BodyWindow;
use anyhow::{Context, Result, ensure};
use base64::Engine;
use pl_acp::session::{
    EntryKind, HistoryCut, HistoryEntry, HistoryHead, HistoryKind, schema::ContentBlock,
};
use serde::{Deserialize, Serialize, ser::SerializeSeq};
use serde_json::{Value, json};
use std::io::{self, Write};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cut {
    thread: String,
    generation: String,
    instance: u64,
    through: usize,
    entries: usize,
    scope: ChatScope,
}

impl Cut {
    pub(super) fn new(resident: &acp::Resident, cut: HistoryCut, scope: ChatScope) -> Self {
        Self {
            thread: resident.target.thread_id.clone(),
            generation: resident.resources.generation.clone(),
            instance: cut.instance,
            through: cut.through,
            entries: cut.entries,
            scope,
        }
    }

    fn belongs_to(&self, resident: &acp::Resident) -> bool {
        self.thread == resident.target.thread_id && self.generation == resident.resources.generation
    }

    pub(super) fn validate(&self, resident: &acp::Resident) -> Result<()> {
        ensure!(
            self.belongs_to(resident),
            "history cut belongs to another session or previous instance"
        );
        Ok(())
    }

    pub(super) fn sdk(&self) -> HistoryCut {
        HistoryCut {
            instance: self.instance,
            through: self.through,
            entries: self.entries,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Before {
    cut: Cut,
    before: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BodyKey {
    cut: Cut,
    entry: usize,
}

pub(super) fn event_id(resident: &acp::Resident, index: usize) -> Result<String> {
    encode(&(
        &resident.target.thread_id,
        &resident.resources.generation,
        index,
    ))
}

fn event_index(resident: &acp::Resident, id: &str) -> Result<usize> {
    let (thread, generation, index): (String, String, usize) =
        decode(id).context("invalid resident history event identity")?;
    ensure!(
        thread == resident.target.thread_id && generation == resident.resources.generation,
        "history event belongs to another session or previous instance"
    );
    Ok(index)
}

fn head(resident: &acp::Resident, entry: HistoryHead) -> Result<Value> {
    let kind = match entry.kind {
        HistoryKind::User => "user",
        HistoryKind::Assistant => "assistant",
        HistoryKind::Tool => "tool",
        HistoryKind::Other => "other",
    };
    Ok(json!({
        "eventId": event_id(resident, entry.index)?,
        "seq": entry.index,
        "kind": kind,
        "preview": entry.preview,
    }))
}

pub(super) fn recent(runtime: &StudioRuntime, resident: &acp::Resident) -> Result<Vec<Value>> {
    let page = runtime
        .acp_history_page(&resident.target, None, None, 16)
        .map_err(acp::business_error)?;
    page.entries
        .into_iter()
        .filter(|entry| matches!(entry.kind, HistoryKind::User | HistoryKind::Assistant))
        .map(|entry| head(resident, entry))
        .collect()
}

fn selected(scope: &ChatScope) -> bool {
    scope.parent_id.is_none()
        && scope
            .query_class()
            .is_none_or(|class| class == "conversation")
}

pub(super) fn close_scope(session: &str, token: &str) -> Result<()> {
    let cut: Cut = decode(token).context("invalid resident history read scope")?;
    ensure!(
        cut.thread == session,
        "history cut belongs to another session"
    );
    Ok(())
}

pub(super) fn read(
    runtime: &StudioRuntime,
    resident: &acp::Resident,
    args: ReadInput,
    demand: ReadDemand,
) -> Result<any_agent::tool::ToolOutput> {
    let read_scope = args.read_scope.as_deref().map(decode::<Cut>).transpose()?;
    let budget = demand.max_bytes as usize;
    if let Some(reference) = args.body_ref {
        let range = args.range.context("range is required for a bodyRef read")?;
        let BodyKey { cut, entry } =
            decode(&reference.body_id).context("invalid body reference")?;
        cut.validate(resident)?;
        if let Some(scope) = &read_scope {
            ensure!(scope == &cut, "bodyRef belongs to another read scope");
        }
        ensure!(
            reference.database_id == cut.generation
                && reference.body_key == "body"
                && reference.owner_event_id == event_id(resident, entry)?
                && selected(&cut.scope),
            "bodyRef belongs to another resident history scope"
        );
        let entry = runtime
            .acp_history_entry(&resident.target, cut.sdk(), entry)
            .map_err(acp::business_error)?;
        ensure!(range.max_bytes > 0, "invalid body range");
        let offset = usize::try_from(range.offset)?;
        let body = entry_window(
            &entry,
            offset,
            range.max_bytes.min(crate::timeline::BODY_CHUNK_READ_BYTES) as usize,
        )?;
        ensure!(
            offset <= body.total,
            "body range starts after the end of the entry"
        );
        ensure!(
            reference.byte_length == body.total as u64,
            "history body changed; read the item again"
        );
        return output(&json!({
            "readScope": encode(&cut)?,
            "window": body.into_window(),
        }));
    }
    if let Some(item) = args.item_id {
        let cut = match read_scope {
            Some(cut) => cut,
            None => Cut::new(
                resident,
                runtime
                    .acp_history_page(&resident.target, None, None, 1)
                    .map_err(acp::business_error)?
                    .cut,
                args.scope.unwrap_or_else(|| ChatScope::conversation(None)),
            ),
        };
        cut.validate(resident)?;
        ensure!(selected(&cut.scope), "item is outside this history scope");
        ensure!(
            args.continuation.is_none(),
            "item has no further body manifest page"
        );
        let index = event_index(resident, &item)?;
        let entry = runtime
            .acp_history_entry(&resident.target, cut.sdk(), index)
            .map_err(acp::business_error)?;
        let body = entry_window(&entry, 0, budget.min(1024))?;
        let token = encode(&cut)?;
        let media_type = if is_plain_text(&entry) {
            "text/plain"
        } else {
            "application/json"
        };
        let inline_text = (body.bytes.len() == body.total)
            .then(|| String::from_utf8(body.bytes).expect("entry body is UTF-8"));
        let body_id = encode(&BodyKey {
            cut: cut.clone(),
            entry: index,
        })?;
        let reference = BodyRef {
            database_id: cut.generation,
            body_id,
            owner_event_id: item.clone(),
            body_key: "body".into(),
            logical_key: None,
            role: "body".into(),
            byte_length: body.total as u64,
            media_type: Some(media_type.into()),
            inline_text,
        };
        let mut manifest = json!({
            "ownerEventId": item,
            "entries": [{"ordinal": 0, "bodyKey": "body", "role": "body",
                         "reference": reference, "mediaType": media_type}],
            "next": null,
        });
        if serde_json::to_vec(&manifest)?.len() > budget {
            manifest["entries"][0]["reference"]
                .as_object_mut()
                .expect("body reference")
                .remove("inlineText");
        }
        ensure!(
            serde_json::to_vec(&manifest)?.len() <= budget,
            "demand cannot fit the body manifest"
        );
        return output(&json!({"readScope": token, "itemId": item, "manifest": manifest}));
    }

    ensure!(
        args.before.is_none() || args.continuation.is_none(),
        "pass only one history continuation"
    );
    let before = args
        .before
        .or(args.continuation)
        .as_deref()
        .map(decode::<Before>)
        .transpose()?;
    if let Some(boundary) = &before {
        boundary.cut.validate(resident)?;
        if let Some(scope) = &read_scope {
            ensure!(
                scope == &boundary.cut,
                "continuation belongs to another read scope"
            );
        }
    }
    let cut = before
        .as_ref()
        .map(|value| &value.cut)
        .or(read_scope.as_ref());
    if let Some(cut) = cut {
        cut.validate(resident)?;
        ensure!(
            args.scope.as_ref().is_none_or(|scope| scope == &cut.scope),
            "history scope changed"
        );
    }
    let scope = args
        .scope
        .or_else(|| cut.map(|cut| cut.scope.clone()))
        .context("scope is required when opening a history read")?;
    let page = runtime
        .acp_history_page(
            &resident.target,
            cut.map(Cut::sdk),
            before.as_ref().map(|value| value.before),
            demand.max_items as usize,
        )
        .map_err(acp::business_error)?;
    let cut = Cut::new(resident, page.cut, scope);
    let token = encode(&cut)?;
    let mut next = selected(&cut.scope).then_some(page.before).flatten();
    let mut entries = if selected(&cut.scope) {
        page.entries
            .into_iter()
            .map(|entry| head(resident, entry))
            .collect::<Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    loop {
        let continuation = next
            .map(|before| {
                encode(&Before {
                    cut: cut.clone(),
                    before,
                })
            })
            .transpose()?;
        let mut page = json!({"cut": {"token": token}, "entries": entries, "next": continuation});
        if serde_json::to_vec(&page)?.len() <= budget {
            return output(&json!({"readScope": token, "historyPage": page}));
        }
        // Entries are newest first; resume at the last retained entry (exclusive).
        let array = page["entries"].as_array_mut().expect("history entries");
        ensure!(
            array.len() > 1,
            "demand cannot fit a history entry and continuation"
        );
        array.pop();
        next = Some(
            array.last().expect("one history entry")["seq"]
                .as_u64()
                .context("entry position")? as usize,
        );
        entries = std::mem::take(array);
    }
}

fn is_plain_text(entry: &HistoryEntry) -> bool {
    matches!(entry, HistoryEntry::Message(chunks) if chunks.iter().all(|(kind, chunk)|
        *kind != EntryKind::Thought && matches!(&chunk.content, ContentBlock::Text(_))))
}

fn entry_window(entry: &HistoryEntry, offset: usize, limit: usize) -> Result<ByteWindow> {
    let mut window = ByteWindow {
        offset,
        limit,
        total: 0,
        bytes: Vec::new(),
    };
    match entry {
        HistoryEntry::Message(chunks) if is_plain_text(entry) => {
            for (_, chunk) in chunks {
                if let ContentBlock::Text(text) = &chunk.content {
                    window.write_all(text.text.as_bytes())?;
                }
            }
        }
        HistoryEntry::Message(chunks) => serde_json::to_writer(&mut window, &MessageBody(chunks))?,
        HistoryEntry::Tool(tool) => serde_json::to_writer(&mut window, tool.as_ref())?,
        HistoryEntry::Other(update) => serde_json::to_writer(&mut window, update.as_ref())?,
    }
    Ok(window)
}

struct MessageBody<'a>(
    &'a [(
        EntryKind,
        std::sync::Arc<pl_acp::session::schema::ContentChunk>,
    )],
);

impl Serialize for MessageBody<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for (kind, chunk) in self.0 {
            let kind = match kind {
                EntryKind::User => "user",
                EntryKind::Text => "text",
                EntryKind::Thought => "thought",
            };
            seq.serialize_element(&(kind, chunk.as_ref()))?;
        }
        seq.end()
    }
}

// Serialize arbitrarily large entries without allocating their complete JSON body.
struct ByteWindow {
    offset: usize,
    limit: usize,
    total: usize,
    bytes: Vec<u8>,
}

impl Write for ByteWindow {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let start = self.offset.saturating_sub(self.total).min(bytes.len());
        let end = self
            .offset
            .saturating_add(self.limit)
            .saturating_sub(self.total)
            .min(bytes.len());
        self.bytes.extend_from_slice(&bytes[start..end]);
        self.total += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl ByteWindow {
    fn into_window(self) -> BodyWindow {
        let eof = self.offset + self.bytes.len() >= self.total;
        let (text, bytes_base64) = match String::from_utf8(self.bytes) {
            Ok(text) => (Some(text), None),
            Err(error) => (
                None,
                Some(base64::engine::general_purpose::STANDARD.encode(error.as_bytes())),
            ),
        };
        BodyWindow {
            offset: self.offset as u64,
            text,
            bytes_base64,
            total_bytes: self.total as u64,
            eof,
        }
    }
}
