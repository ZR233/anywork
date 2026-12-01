//! Live output retained by the execution owner for running tools.
use std::sync::Arc;

use super::{ContentBaseline, ContentBlock, ContentIncrement};

/// Largest live output one running operation may keep observed.
///
/// It bounds the resident live window, not the operation's canonical result: a producer that
/// reaches this ceiling rolls its window over and reports the shift as an explicit replacement
/// instead of silently dropping the head of an append-only body.
pub const MAX_TOOL_PROGRESS_BYTES: u64 = 64 * 1024;

/// Largest number of live output identities one running operation may keep observed.
pub const MAX_TOOL_PROGRESS_PARTS: usize = 64;

/// One live observed output part of a running operation, under a producer-chosen identity.
///
/// The identity is opaque to core: the producer names its own output domains (for example the
/// merged command stream) and core never parses the key, matches it against a tool's structure or
/// infers it from the text. Every observation of one identity shares the chunks observed before it,
/// so appending a delta costs one chunk and a new snapshot is a pointer clone. The shared prefix
/// chain is also the lineage a consumer verifies with
/// [`ToolProgressPart::increment_since`]: an append keeps the baseline an ancestor and reports only
/// the missing bytes, while a bounded window that dropped its head no longer contains the baseline
/// and reports a whole replacement instead.
#[derive(Debug, Clone)]
pub struct ToolProgressPart {
    id: Arc<str>,
    version: u64,
    content: Arc<ContentBlock>,
}

impl ToolProgressPart {
    /// Restores one complete observation as a new baseline, without a prefix lineage.
    pub fn from_current(id: String, version: u64, text: String) -> Self {
        Self {
            id: Arc::from(id),
            version,
            content: ContentBlock::from_text(&text),
        }
    }

    /// First observation of `id`; content starts empty and the version starts at zero.
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self {
            id: id.into(),
            version: 0,
            content: ContentBlock::empty(),
        }
    }

    /// Stable producer-chosen identity of this output part.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Content version, advanced by every accepted observation of this part.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Shared immutable content block; cloning it is a pointer clone.
    pub fn content(&self) -> &Arc<ContentBlock> {
        &self.content
    }

    /// Bytes currently observed for this part.
    pub fn len(&self) -> usize {
        self.content.len()
    }

    /// Reports whether no byte has been observed for this part yet.
    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    /// Complete text observed for this part.
    pub fn text(&self) -> String {
        self.content.text()
    }

    /// Records the whole currently observed text as a verifiable consumer baseline.
    pub fn baseline(&self) -> ContentBaseline {
        ContentBlock::baseline(&self.content)
    }

    /// Increment to deliver relative to `baseline`, verified against the shared prefix chain.
    ///
    /// A baseline whose block is no longer an ancestor — for example after a bounded window was
    /// replaced — reports [`ContentIncrement::Replace`] instead of appending to a body that changed
    /// identity under the same part.
    pub fn increment_since(&self, baseline: &ContentBaseline) -> ContentIncrement {
        ContentBlock::increment_since(&self.content, baseline)
    }

    /// Same identity observing `update`; the content version advances by one real change.
    fn observed(&self, update: &ToolProgressUpdate) -> Self {
        match update {
            ToolProgressUpdate::Append { chunk, .. } => {
                if chunk.is_empty() {
                    return self.clone();
                }
                Self {
                    id: self.id.clone(),
                    version: self.version.saturating_add(1),
                    content: ContentBlock::append(&self.content, chunk),
                }
            }
            ToolProgressUpdate::Replace { text, .. } => {
                // Re-sending the same bounded window is not a new version. The comparison walks the
                // shared chain, so a genuinely different body never materializes the observed text
                // just to be compared.
                if text.len() == self.content.len()
                    && ContentBlock::text_eq(
                        &self.content,
                        &ContentBlock::from_shared(text.clone()),
                    )
                {
                    return self.clone();
                }
                Self {
                    id: self.id.clone(),
                    version: self.version.saturating_add(1),
                    content: ContentBlock::from_shared(text.clone()),
                }
            }
        }
    }
}

/// One increment a producer reports for its own live output.
///
/// The producer keeps the shared prefix chain and sends only what changed, so an append carries one
/// chunk instead of the whole accumulated text. `Replace` is how a bounded window states that its
/// body no longer extends the previous one: the consumer must take the whole text instead of
/// appending onto a prefix that changed identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolProgressUpdate {
    /// Bytes appended to `part`, keeping every byte already observed for it.
    Append { part: Arc<str>, chunk: Arc<str> },
    /// `part`'s authoritative live body becomes exactly `text`.
    Replace { part: Arc<str>, text: Arc<str> },
}

impl ToolProgressUpdate {
    /// Append `chunk` to the output part `part`.
    pub fn append(part: impl Into<Arc<str>>, chunk: impl Into<Arc<str>>) -> Self {
        Self::Append {
            part: part.into(),
            chunk: chunk.into(),
        }
    }

    /// Replace the whole live body of the output part `part` with `text`.
    pub fn replace(part: impl Into<Arc<str>>, text: impl Into<Arc<str>>) -> Self {
        Self::Replace {
            part: part.into(),
            text: text.into(),
        }
    }

    /// Output identity this increment belongs to.
    pub fn part(&self) -> &str {
        match self {
            Self::Append { part, .. } | Self::Replace { part, .. } => part,
        }
    }
}

/// Target confirmed by the tool for this invocation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolExecutionMetadata {
    /// Explicit domain in the tool input, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_domain: Option<String>,
    /// Actual execution domain ID after alias resolution.
    pub domain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Working directory resolved by the selected target, when applicable.
    #[serde(rename = "cwd", default, skip_serializing_if = "Option::is_none")]
    pub resolved_cwd: Option<String>,
}

/// Confirmed execution target and bounded live output of one running operation.
///
/// The snapshot holds at most one current entry per output identity, and every entry shares its
/// immutable content block with the observations before it. A slow consumer therefore recovers the
/// newest authoritative body from the block — verified with
/// [`ToolProgressPart::increment_since`] against the shared prefix lineage — instead of replaying a
/// delta queue, and it never has to re-encode the output while the operation is streaming. Text is
/// materialized once, at the boundary that encodes a canonical result or a durable receipt, and the
/// resident bytes are bounded by [`MAX_TOOL_PROGRESS_BYTES`].
#[derive(Debug, Clone, Default)]
pub struct ToolProgress {
    version: u64,
    parts: Arc<[ToolProgressPart]>,
    execution: Option<Arc<ToolExecutionMetadata>>,
}

impl ToolProgress {
    /// Snapshot of the current parts at one monotonic version.
    pub fn new(version: u64, parts: Vec<ToolProgressPart>) -> Self {
        Self::from_current(version, parts, None)
    }

    pub(crate) fn from_current(
        version: u64,
        parts: Vec<ToolProgressPart>,
        execution: Option<ToolExecutionMetadata>,
    ) -> Self {
        Self {
            version,
            parts: parts.into(),
            execution: execution.map(Arc::new),
        }
    }

    /// Confirmed target, available before any output is produced.
    pub fn execution(&self) -> Option<&ToolExecutionMetadata> {
        self.execution.as_deref()
    }

    pub(crate) fn with_execution(&self, execution: ToolExecutionMetadata) -> Self {
        Self {
            version: self.version.saturating_add(1),
            parts: self.parts.clone(),
            execution: Some(Arc::new(execution)),
        }
    }

    /// Monotonic version of this observation snapshot.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Current output observations, at most one entry per identity.
    pub fn parts(&self) -> &[ToolProgressPart] {
        &self.parts
    }

    /// Reports whether no output identity is observed yet.
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// Number of currently observed output identities.
    pub fn len(&self) -> usize {
        self.parts.len()
    }

    /// Current observation of one output identity.
    pub fn part(&self, id: &str) -> Option<&ToolProgressPart> {
        self.parts.iter().find(|part| part.id() == id)
    }

    /// Total accepted bytes across every part, without materializing any text.
    pub fn bytes(&self) -> u64 {
        self.parts
            .iter()
            .fold(0u64, |total, part| total.saturating_add(part.len() as u64))
    }

    /// Total accepted bytes after `update` would be applied, without applying it.
    ///
    /// The owner charges this total against the operation's reliable quota **before** it accepts
    /// the increment, so a refusal leaves the accepted parts exactly as they were.
    pub fn bytes_after(&self, update: &ToolProgressUpdate) -> u64 {
        match update {
            ToolProgressUpdate::Append { chunk, .. } => {
                self.bytes().saturating_add(chunk.len() as u64)
            }
            ToolProgressUpdate::Replace { text, .. } => {
                let current = self.part(update.part()).map_or(0, |part| part.len() as u64);
                self.bytes()
                    .saturating_sub(current)
                    .saturating_add(text.len() as u64)
            }
        }
    }

    /// Number of parts after `update` would be applied, without applying it.
    pub fn parts_after(&self, update: &ToolProgressUpdate) -> usize {
        if self.part(update.part()).is_some() {
            self.parts.len()
        } else {
            self.parts.len().saturating_add(1)
        }
    }

    /// Applies one accepted increment and advances the snapshot version by one real change.
    ///
    /// An update that does not change the observed body — an empty append, or the same bounded
    /// window reported twice — keeps this snapshot's version, so a consumer that compares versions
    /// never re-projects a body that did not move.
    pub fn applied(&self, update: &ToolProgressUpdate) -> Self {
        let id = update.part();
        let mut parts = self.parts.to_vec();
        let changed = match parts.iter_mut().find(|part| part.id() == id) {
            Some(part) => {
                let next = part.observed(update);
                let changed = next.version() != part.version();
                *part = next;
                changed
            }
            None => {
                let part = ToolProgressPart::new(id).observed(update);
                if part.is_empty() {
                    return self.clone();
                }
                parts.push(part);
                true
            }
        };
        if !changed {
            return self.clone();
        }
        Self {
            version: self.version.saturating_add(1),
            parts: parts.into(),
            execution: self.execution.clone(),
        }
    }

    /// Shared content block of the operation's whole live output, without materializing it.
    ///
    /// A single-part observation — the shape a command producer publishes — returns the part's
    /// block directly, so a live projection shares the same allocation instead of copying the text.
    /// A multi-part observation is concatenated once here; producers that publish one merged part
    /// never take that path.
    pub fn content(&self) -> Arc<ContentBlock> {
        match self.parts.as_ref() {
            [] => ContentBlock::empty(),
            [part] => part.content().clone(),
            parts => {
                let mut text =
                    String::with_capacity(parts.iter().map(ToolProgressPart::len).sum::<usize>());
                for part in parts {
                    text.push_str(&part.text());
                }
                ContentBlock::from_shared(Arc::from(text.as_str()))
            }
        }
    }
}
