//! ACP v1 thread entries. Only the tail message or assistant part can grow.
use std::collections::HashMap;
use std::sync::Arc;

use super::schema::*;

pub(super) type Position = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    User,
    Text,
    Thought,
}

/// Stable entry category (independent of later tool call updates).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryKind {
    User,
    Assistant,
    Tool,
    Other,
}

/// Instance-local history boundary. Only pass a cut returned by this Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryCut {
    pub instance: u64,
    pub through: usize,
    pub entries: usize,
}

#[derive(Debug)]
pub struct HistoryHead {
    pub index: usize,
    pub kind: HistoryKind,
    /// Bounded preview of user/assistant text, excluding thoughts.
    pub preview: String,
}

#[derive(Debug)]
pub struct HistoryPage {
    pub cut: HistoryCut,
    pub entries: Vec<HistoryHead>,
    /// Exclusive entry index for the next (older) page at this cut.
    pub before: Option<usize>,
}

/// Ordered content from one resident entry, shared with the display model.
#[derive(Debug)]
pub enum HistoryEntry {
    Message(Vec<(EntryKind, Arc<ContentChunk>)>),
    /// Latest projection of a tool anchored within the cut.
    Tool(Arc<ToolCall>),
    Other(Arc<SessionUpdate>),
}

#[derive(Debug)]
pub struct HistoryText {
    pub text: String,
    /// Next UTF-8 byte offset in concatenated user/assistant text.
    pub next: Option<usize>,
}

/// A change at a stable, zero-based position in the current session instance.
#[derive(Debug, Clone, PartialEq)]
pub enum EntryChange {
    /// Marks an existing text part after its prompt ended successfully.
    FinalText {
        index: u64,
        part: u64,
        completed_at_ms: i64,
    },
    /// Append these blocks to the given part of a message.
    Message {
        index: u64,
        part: u64,
        kind: EntryKind,
        /// Host association of the original local user entry.
        client_input_id: Option<Arc<str>>,
        chunks: Vec<ContentChunk>,
    },
    /// Insert or replace the complete tool call at its original position.
    Tool {
        index: u64,
        call: ToolCall,
    },
    Other {
        index: u64,
        update: SessionUpdate,
    },
}

struct Stamped<T> {
    position: Position,
    value: Arc<T>,
}

impl<T> Stamped<T> {
    fn new(position: Position, value: T) -> Self {
        Self {
            position,
            value: Arc::new(value),
        }
    }
}

struct Part {
    kind: EntryKind,
    id: Option<MessageId>,
    chunks: Vec<Stamped<ContentChunk>>,
}

impl Part {
    fn new(kind: EntryKind, position: Position, chunk: ContentChunk) -> Self {
        Self {
            kind,
            id: chunk.message_id.clone(),
            chunks: vec![Stamped::new(position, chunk)],
        }
    }

    fn accepts(&self, id: Option<&MessageId>) -> bool {
        self.id
            .as_ref()
            .zip(id)
            .is_none_or(|(left, right)| left == right)
    }

    fn claim_id(&mut self, id: Option<&MessageId>) {
        if self.id.is_none() {
            self.id = id.cloned();
        }
    }

    fn append(&mut self, position: Position, chunk: ContentChunk) {
        self.claim_id(chunk.message_id.as_ref());
        self.chunks.push(Stamped::new(position, chunk));
    }
}

enum Entry {
    User {
        part: Part,
        optimistic: bool,
        client_input_id: Option<Arc<str>>,
    },
    Assistant(Vec<Part>),
    Tool(Stamped<ToolCall>),
    Other(Stamped<SessionUpdate>),
}

#[derive(Clone, Copy)]
pub(super) struct FinalText {
    pub index: usize,
    pub part: usize,
    pub completed_at_ms: i64,
}

#[derive(Default)]
pub(super) struct Thread {
    entries: Vec<Entry>,
    tool_indices: HashMap<ToolCallId, usize>,
    message_boundary: usize,
    last_text: Option<(usize, usize)>,
    // Ordered after all entries of the prompt, without occupying a display row.
    completions: HashMap<usize, (Position, FinalText)>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Cursor {
    pub(super) entry: usize,
    part: usize,
    chunk: usize,
    completion_read: bool,
}

pub(super) enum Item {
    Completion(FinalText),
    Chunk {
        index: usize,
        part: usize,
        kind: EntryKind,
        client_input_id: Option<Arc<str>>,
        chunk: Arc<ContentChunk>,
    },
    Tool {
        index: usize,
        call: Arc<ToolCall>,
    },
    Other {
        index: usize,
        update: Arc<SessionUpdate>,
    },
}

impl Thread {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn history_head(&self, index: usize, through: Position) -> HistoryHead {
        let kind = match &self.entries[index] {
            Entry::User { .. } => HistoryKind::User,
            Entry::Assistant(_) => HistoryKind::Assistant,
            Entry::Tool(_) => HistoryKind::Tool,
            Entry::Other(_) => HistoryKind::Other,
        };
        HistoryHead {
            index,
            kind,
            preview: self
                .history_text(index, through, 0, 256)
                .expect("zero is always a valid text offset")
                .text,
        }
    }

    pub(super) fn history_entry(&self, index: usize, through: Position) -> HistoryEntry {
        let parts = match &self.entries[index] {
            Entry::User { part, .. } => std::slice::from_ref(part),
            Entry::Assistant(parts) => parts,
            Entry::Tool(tool) => return HistoryEntry::Tool(tool.value.clone()),
            Entry::Other(update) => return HistoryEntry::Other(update.value.clone()),
        };
        HistoryEntry::Message(
            parts
                .iter()
                .flat_map(|part| {
                    part.chunks
                        .iter()
                        .take_while(move |chunk| chunk.position < through)
                        .map(|chunk| (part.kind, chunk.value.clone()))
                })
                .collect(),
        )
    }

    pub(super) fn history_text(
        &self,
        index: usize,
        through: Position,
        offset: usize,
        limit: usize,
    ) -> Result<HistoryText, super::Error> {
        let parts = match &self.entries[index] {
            Entry::User { part, .. } => std::slice::from_ref(part),
            Entry::Assistant(parts) => parts,
            _ => &[],
        };
        let mut text = String::new();
        let mut skip = offset;
        for part in parts.iter().filter(|part| part.kind != EntryKind::Thought) {
            for chunk in part
                .chunks
                .iter()
                .take_while(|chunk| chunk.position < through)
            {
                let ContentBlock::Text(block) = &chunk.value.content else {
                    continue;
                };
                if skip >= block.text.len() {
                    skip -= block.text.len();
                    continue;
                }
                let remaining = block.text.get(skip..).ok_or(super::Error::InvalidOption)?;
                skip = 0;
                let take = remaining.floor_char_boundary(limit.saturating_sub(text.len()));
                text.push_str(&remaining[..take]);
                if take < remaining.len() {
                    return Ok(HistoryText {
                        next: Some(offset + text.len()),
                        text,
                    });
                }
            }
        }
        if skip != 0 {
            return Err(super::Error::InvalidOption);
        }
        Ok(HistoryText { text, next: None })
    }

    pub(super) fn prompt(
        &mut self,
        position: Position,
        blocks: Vec<ContentBlock>,
        client_input_id: Option<Arc<str>>,
    ) {
        self.last_text = None;
        if !blocks.is_empty() {
            self.entries.push(Entry::User {
                part: Part {
                    kind: EntryKind::User,
                    id: None,
                    chunks: blocks
                        .into_iter()
                        .map(|block| Stamped::new(position, ContentChunk::new(block)))
                        .collect(),
                },
                optimistic: true,
                client_input_id,
            });
        }
    }

    pub(super) fn discard_unsent_prompt(&mut self) {
        assert!(matches!(
            self.entries.pop(),
            Some(Entry::User {
                optimistic: true,
                ..
            })
        ));
    }

    pub(super) fn start_prompt_without_user_entry(&mut self) {
        self.last_text = None;
        self.message_boundary = self.entries.len();
    }

    pub(super) fn message(&mut self, position: Position, kind: EntryKind, chunk: ContentChunk) {
        let has_text = kind == EntryKind::Text
            && matches!(&chunk.content, ContentBlock::Text(text) if !text.text.trim().is_empty());
        let id = chunk.message_id.as_ref();
        let tail = (self.entries.len() > self.message_boundary)
            .then(|| self.entries.last_mut())
            .flatten();
        if kind == EntryKind::User {
            if let Some(Entry::User {
                part, optimistic, ..
            }) = tail
                && part.accepts(id)
            {
                if *optimistic
                    && part
                        .chunks
                        .iter()
                        .any(|item| item.value.content == chunk.content)
                {
                    part.claim_id(id);
                    return;
                }
                if !*optimistic || part.id.is_some() || id.is_none() {
                    part.append(position, chunk);
                    return;
                }
            }
            self.entries.push(Entry::User {
                part: Part::new(kind, position, chunk),
                optimistic: false,
                client_input_id: None,
            });
        } else if let Some(Entry::Assistant(parts)) = tail {
            if let Some(part) = parts
                .last_mut()
                .filter(|part| part.kind == kind && part.accepts(id))
            {
                part.append(position, chunk);
            } else {
                parts.push(Part::new(kind, position, chunk));
            }
        } else {
            self.entries
                .push(Entry::Assistant(vec![Part::new(kind, position, chunk)]));
        }
        if has_text && let Some(Entry::Assistant(parts)) = self.entries.last() {
            self.last_text = Some((self.entries.len() - 1, parts.len() - 1));
        }
    }

    pub(super) fn finish_text(&mut self, position: Position, completed_at_ms: i64) {
        if let Some((index, part)) = self.last_text.take() {
            self.message_boundary = self.entries.len();
            self.completions.insert(
                self.message_boundary,
                (
                    position,
                    FinalText {
                        index,
                        part,
                        completed_at_ms,
                    },
                ),
            );
        }
    }

    pub(super) fn other(&mut self, position: Position, update: SessionUpdate) {
        self.entries
            .push(Entry::Other(Stamped::new(position, update)));
    }

    pub(super) fn tool(&self, id: &ToolCallId) -> Option<(usize, Position, &Arc<ToolCall>)> {
        let index = *self.tool_indices.get(id)?;
        let Entry::Tool(call) = &self.entries[index] else {
            unreachable!("tool index points to its entry");
        };
        Some((index, call.position, &call.value))
    }

    pub(super) fn insert_tool(&mut self, position: Position, call: ToolCall) {
        self.tool_indices
            .insert(call.tool_call_id.clone(), self.entries.len());
        self.entries.push(Entry::Tool(Stamped::new(position, call)));
    }

    pub(super) fn patch_tool(&mut self, index: usize, patch: ToolCallUpdate) {
        let Entry::Tool(call) = &mut self.entries[index] else {
            unreachable!("tool index points to its entry");
        };
        let call = Arc::make_mut(&mut call.value);
        call.update(patch.fields);
        if patch.meta.is_some() {
            call.meta = patch.meta;
        }
    }

    pub(super) fn replace_tool(&mut self, index: usize, replacement: ToolCall) {
        let Entry::Tool(call) = &mut self.entries[index] else {
            unreachable!("tool index points to its entry");
        };
        call.value = Arc::new(replacement);
    }

    pub(super) fn tool_item(&self, index: usize) -> Item {
        let Entry::Tool(call) = &self.entries[index] else {
            unreachable!("tool index points to its entry");
        };
        Item::Tool {
            index,
            call: call.value.clone(),
        }
    }

    /// A cursor at the end of the last message can still read newly appended blocks.
    pub(super) fn next(&self, mut cursor: Cursor) -> Option<(Position, Item, Cursor)> {
        loop {
            let index = cursor.entry;
            if !cursor.completion_read
                && let Some((position, change)) = self.completions.get(&index)
            {
                cursor.completion_read = true;
                return Some((*position, Item::Completion(*change), cursor));
            }
            let (parts, client_input_id) = match self.entries.get(index)? {
                Entry::User {
                    part,
                    client_input_id,
                    ..
                } => (std::slice::from_ref(part), client_input_id.clone()),
                Entry::Assistant(parts) => (parts.as_slice(), None),
                Entry::Tool(call) => {
                    return Some((call.position, self.tool_item(index), cursor.next_entry()));
                }
                Entry::Other(update) => {
                    return Some((
                        update.position,
                        Item::Other {
                            index,
                            update: update.value.clone(),
                        },
                        cursor.next_entry(),
                    ));
                }
            };
            if let Some(chunk) = parts[cursor.part].chunks.get(cursor.chunk) {
                let item = Item::Chunk {
                    index,
                    part: cursor.part,
                    kind: parts[cursor.part].kind,
                    client_input_id,
                    chunk: chunk.value.clone(),
                };
                cursor.chunk += 1;
                return Some((chunk.position, item, cursor));
            }
            if cursor.part + 1 < parts.len() {
                cursor.part += 1;
                cursor.chunk = 0;
            } else {
                cursor = cursor.next_entry();
            }
        }
    }
}

impl Cursor {
    fn next_entry(self) -> Self {
        Self {
            entry: self.entry + 1,
            ..Self::default()
        }
    }
}
