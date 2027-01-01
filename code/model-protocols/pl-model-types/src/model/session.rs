//! Model invocation ports. Implementations own protocols, encoding, and physical connections.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::future::BoxFuture;
use pl_agent_tool::ToolDefinition;
use serde::{Deserialize, Serialize};
pub use tokio_util::sync::CancellationToken;

use self::presentation::PresentationPart;
pub mod presentation;
use crate::context::{
    ContextContent, ContextRecords, ContextSnapshot, ContextSource, OpaquePayload,
};

mod call_port;
mod current;
pub use call_port::{ApiCallEventSink, ModelCallPort, ReceiptAdmissionError, ReceiptTicket};
mod member;
pub use current::{DraftPublisher, ModelCallExit, ModelDraft};
pub use member::{
    ApiCallEvent, ModelCompletedMember, ModelConnectionEvent, ModelConnectionEventKind,
    ModelConnectionFact, ModelConnectionReasonKind, ModelContentAvailableMember, ModelMemberError,
    ModelMemberObservation, ModelMemberObserver, ModelStartedMember,
};

/// Factory for independent Thread sessions. Clients may share pools, but never mutable history.
pub trait Model: Send + Sync + 'static {
    /// Opens a fresh session; the returned owner must be closed before its Thread is released.
    fn open_session(&self) -> impl Future<Output = Result<DynModelSession, ModelError>> + Send;
}

trait ErasedModel: Send + Sync {
    fn open_session(&self) -> BoxFuture<'_, Result<DynModelSession, ModelError>>;
}
impl<T: Model> ErasedModel for T {
    fn open_session(&self) -> BoxFuture<'_, Result<DynModelSession, ModelError>> {
        Box::pin(Model::open_session(self))
    }
}

/// Shareable factory erasure; each invocation must return an independently owned session.
#[derive(Clone)]
pub struct ModelFactory(Arc<dyn ErasedModel>);
impl ModelFactory {
    /// Erases a model factory without opening a session or starting model work.
    pub fn new(model: impl Model) -> Self {
        Self(Arc::new(model))
    }
    /// Opens a session with panic isolation at the implementation boundary.
    ///
    /// # Errors
    /// Preserves model construction failures and reports panicking factories.
    pub async fn open_session(&self) -> Result<DynModelSession, ModelError> {
        crate::__error_record::catch_boundary("model factory", async {
            self.0.open_session().await
        })
        .await
        .map_err(ModelError::from_panic)?
    }
}
impl fmt::Debug for ModelFactory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ModelFactory")
            .finish_non_exhaustive()
    }
}

/// Serial model resource owned by one Thread incarnation.
pub trait ModelSession: Send + 'static {
    /// Freezes implementation selection and request material before dispatch.
    fn prepare(
        &mut self,
        request: ModelRequest,
    ) -> impl Future<Output = Result<PreparedModelCall, ModelError>> + Send;

    /// Stops and waits for owned resources. A failed close retains the implementation for retry.
    fn close(&mut self) -> impl Future<Output = Result<(), ModelError>> + Send;
}

/// Opaque, non-authorizing identity of the presentation contract frozen for a tool call.
///
/// Unknown strings are valid data. Core neither parses versions nor chooses a renderer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolPresentationContract(String);

impl ToolPresentationContract {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn generic() -> Self {
        Self::new("generic@1")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Frozen local tool declaration sent alongside model context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelToolDeclaration {
    pub tool_id: String,
    pub definition: ToolDefinition,
    /// Eligibility for provider programmatic calling, independent of execution authority.
    pub allow_programmatic: bool,
    /// Presentation evidence is independent of the model protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_contract: Option<ToolPresentationContract>,
}

/// Maximum tool-call concurrency admitted by the frozen executor catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolCallMode {
    Sequential,
    Parallel,
}

/// Logical conversation affinity. It never identifies an execution or grants access to history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CacheScopeId(Arc<str>);

impl CacheScopeId {
    /// Root conversations and independent branches keep the existing thread-derived namespace.
    pub fn for_thread(id: &str) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Immutable preparation input. Cancellation remains live while the content stays frozen.
#[derive(Debug, Clone)]
pub struct ModelRequest {
    /// Single ordered stream port carrying coalescing live previews, recovery state, and reliable members.
    pub stream: Option<ModelStreamSender>,
    pub thread_id: String,
    /// Frozen by the owner, including for context preparation and retries.
    pub cache_scope_id: CacheScopeId,
    pub turn_id: String,
    pub attempt_id: String,
    pub context: ContextSnapshot,
    pub tools: Arc<[ModelToolDeclaration]>,
    pub tool_call_mode: ToolCallMode,
    /// Frozen tool IDs that must be the only tool call in a response.
    pub solo_tool_ids: Arc<[String]>,
    pub committed_private_context: Option<OpaquePayload>,
    pub resources: Option<crate::context::ResourceAccess>,
    pub cancellation: CancellationToken,
}

/// Channel the adapter assigned to one assistant-visible text part.
///
/// Core owns this port vocabulary so a live projection can label a provider part without depending
/// on a product protocol; each adapter maps its own channel type into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelTextChannel {
    User,
    Commentary,
    Final,
}

impl ModelTextChannel {
    /// Stable channel label shared by observation and model-wire diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Commentary => "commentary",
            Self::Final => "final",
        }
    }
}

/// Request-scoped aggregate channel used when an adapter reports no provider item boundaries.
///
/// The channel stands in for the whole assistant output of its kind, so it is the stable identity a
/// live projection and the terminal item for that same output share. It never mixes kinds: `Text`
/// carries assistant text, while `Reasoning` carries raw reasoning content. A reasoning *summary* is
/// always one part of a provider item, so it is observed as a provider part rather than through an
/// aggregate channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AggregateChannel {
    Text,
    Reasoning,
}

/// Kind of provider item that owns one observed part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObservedItemKind {
    Text(ModelTextChannel),
    Reasoning,
}

/// Stable discriminator of one part inside a provider item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObservedPartKind {
    OutputText,
    ReasoningText,
    SummaryText,
}

/// Stable identity of one part of one provider item.
///
/// The provider item id plus the part kind and content index define the row; the output index and
/// provider part ids can arrive after streaming starts and are therefore not part of the identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPartIdentity {
    pub item_id: Arc<str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_index: Option<u32>,
    pub item_kind: ObservedItemKind,
    pub part: ObservedPartKind,
    pub content_index: u32,
}

impl ProviderPartIdentity {
    /// The part discriminator [`presentation::presentation_item_id`] reserves and finalizes.
    pub fn presentation_part(&self) -> PresentationPart {
        match self.part {
            ObservedPartKind::OutputText => PresentationPart::OutputText(self.content_index),
            ObservedPartKind::ReasoningText => PresentationPart::ReasoningText(self.content_index),
            ObservedPartKind::SummaryText => PresentationPart::SummaryText(self.content_index),
        }
    }
}

/// Stable identity of one live observation in the current preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObservedPartIdentity {
    /// Channel aggregate published before the adapter itemizes the response.
    Aggregate { channel: AggregateChannel },
    /// One part of one provider item.
    Provider(ProviderPartIdentity),
}

/// Immutable, append-only text observed for one live part.
///
/// Every observation shares the chunks observed before it instead of copying the text, so appending
/// one delta costs a single chunk and a new snapshot is a pointer clone. The shared prefix chain is
/// also the lineage a consumer verifies: [`ContentBlock::increment_since`] only reports appended
/// bytes while the consumer's delivered block is still an ancestor, and reports a whole replacement
/// otherwise. Drop walks the prefix iteratively because a per-chunk recursive drop would recurse
/// once per delta and overflow the stack on a long response.
pub struct ContentBlock {
    chunk: Arc<str>,
    prefix: Option<Arc<ContentBlock>>,
    len: usize,
}

/// Increment of an observed part relative to the prefix a consumer already delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentIncrement {
    /// The consumer's baseline is already the whole observed text.
    Current,
    /// The observed text still extends the baseline; these bytes are new.
    Append(String),
    /// The observed text no longer extends the baseline; replace the delivered body with this.
    Replace(String),
}

/// Proof that a consumer delivered exactly the prefix held by one observed content block.
///
/// A baseline holds the immutable block the consumer delivered, so a later observation can verify
/// that the consumer is still on its shared prefix chain instead of trusting a stale byte count.
/// After an authoritative replacement the old baseline is no longer an ancestor and the increment
/// reports a whole replacement instead of appending the new body to the old text.
#[derive(Debug, Clone)]
pub struct ContentBaseline {
    block: Arc<ContentBlock>,
}

impl ContentBaseline {
    /// Bytes delivered when this baseline was recorded.
    pub fn len(&self) -> usize {
        self.block.len()
    }

    /// Reports whether the baseline holds no delivered byte.
    pub fn is_empty(&self) -> bool {
        self.block.is_empty()
    }
}

impl ContentBlock {
    /// Shared empty block that every observed text starts from.
    pub fn empty() -> Arc<Self> {
        static EMPTY: OnceLock<Arc<ContentBlock>> = OnceLock::new();
        EMPTY
            .get_or_init(|| {
                Arc::new(Self {
                    chunk: Arc::from(""),
                    prefix: None,
                    len: 0,
                })
            })
            .clone()
    }

    /// Single-chunk block holding exactly `text`.
    pub fn from_text(text: &str) -> Arc<Self> {
        if text.is_empty() {
            return Self::empty();
        }
        Arc::new(Self {
            chunk: Arc::from(text),
            prefix: None,
            len: text.len(),
        })
    }

    /// Single-chunk block that takes over an already shared text without copying it again.
    ///
    /// A producer that rolled its bounded window over already holds the tail as a shared
    /// `Arc<str>`; wrapping it here keeps that one allocation instead of materializing the same
    /// bytes a second time.
    pub fn from_shared(text: Arc<str>) -> Arc<Self> {
        if text.is_empty() {
            return Self::empty();
        }
        let len = text.len();
        Arc::new(Self {
            chunk: text,
            prefix: None,
            len,
        })
    }

    /// Captures shared chunks with their absolute byte offsets in ascending order.
    ///
    /// This walks the lineage once when a content owner builds or hands off its range index.
    /// Only Arc handles are cloned; no text is flattened. Range readers should retain that index
    /// instead of enumerating this chain for every requested window.
    pub fn shared_chunks(&self) -> Vec<(usize, Arc<str>)> {
        let mut chunks = Vec::new();
        let mut node = Some(self);
        while let Some(block) = node {
            if !block.chunk.is_empty() {
                chunks.push((block.len - block.chunk.len(), Arc::clone(&block.chunk)));
            }
            node = block.prefix.as_deref();
        }
        chunks.reverse();
        chunks
    }

    /// Observation of `delta` appended after every byte `block` already observed.
    pub fn append(block: &Arc<Self>, delta: &str) -> Arc<Self> {
        if delta.is_empty() {
            return block.clone();
        }
        Arc::new(Self {
            chunk: Arc::from(delta),
            prefix: Some(block.clone()),
            len: block.len.saturating_add(delta.len()),
        })
    }

    /// Total observed bytes, including every shared prefix.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Reports whether no byte has been observed yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Complete observed text.
    pub fn text(&self) -> String {
        self.suffix_since(0).unwrap_or_default()
    }

    /// Bytes observed after `delivered_bytes`.
    ///
    /// Returns `None` when `delivered_bytes` exceeds the observed length or is not a UTF-8 boundary
    /// of the observed text, so a misaligned offset is reported instead of panicking. The count
    /// alone does not prove the prefix is still valid; use [`ContentBlock::increment_since`] when a
    /// consumer must verify its baseline.
    pub fn suffix_since(&self, delivered_bytes: usize) -> Option<String> {
        if delivered_bytes > self.len {
            return None;
        }
        let mut chunks: Vec<&str> = Vec::new();
        let mut node = self;
        loop {
            let start = node.prefix.as_deref().map_or(0, ContentBlock::len);
            if delivered_bytes <= start {
                chunks.push(node.chunk.as_ref());
            } else {
                let offset = delivered_bytes - start;
                if offset > node.chunk.len() || !node.chunk.is_char_boundary(offset) {
                    return None;
                }
                chunks.push(&node.chunk[offset..]);
                break;
            }
            match node.prefix.as_deref() {
                Some(prefix) => node = prefix,
                None => break,
            }
        }
        chunks.reverse();
        Some(chunks.concat())
    }

    /// Records the whole observed block as a verifiable baseline for one consumer.
    pub fn baseline(block: &Arc<Self>) -> ContentBaseline {
        ContentBaseline {
            block: block.clone(),
        }
    }

    /// Bytes observed after the shared block `previous`, without materializing the text.
    ///
    /// Returns `Some` with the appended bytes while `previous` is still an ancestor of the shared
    /// prefix chain (an empty string means the observation did not change), and `None` when the
    /// chain no longer contains `previous` — for example after [`ObservedPart::authorized`] replaced
    /// the body, so a consumer must replace its whole copy instead of appending to a stale prefix.
    pub fn appended_since(block: &Arc<Self>, previous: &Arc<Self>) -> Option<String> {
        let mut node = block.clone();
        loop {
            if Arc::ptr_eq(&node, previous) {
                return block.suffix_since(previous.len);
            }
            node = node.prefix.clone()?;
        }
    }

    /// Byte-for-byte equality of two observed texts without materializing either.
    ///
    /// Two observations that share a block are equal by pointer. Otherwise the walk compares the
    /// non-empty chunks in order, so a semantic check on a cold path never allocates the whole text.
    pub fn text_eq(left: &Arc<Self>, right: &Arc<Self>) -> bool {
        if Arc::ptr_eq(left, right) {
            return true;
        }
        Self::chain_eq(left, right)
    }

    /// Non-empty chunks of the observed text in content order (root -> tip).
    ///
    /// The walk collects only the shared chunk pointers, so it never copies the text itself.
    fn chunks_in_order(&self) -> Vec<&str> {
        let mut chunks: Vec<&str> = Vec::new();
        let mut node = self;
        loop {
            if !node.chunk.is_empty() {
                chunks.push(node.chunk.as_ref());
            }
            match node.prefix.as_deref() {
                Some(prefix) => node = prefix,
                None => break,
            }
        }
        chunks.reverse();
        chunks
    }

    /// Byte-for-byte equality of two observed texts without materializing either.
    ///
    /// The two observations may have different chunk boundaries (one long chunk versus several
    /// appended ones), so the walk streams both byte runs and compares them in place. Nothing is
    /// allocated beyond the chunk pointers, keeping even a cold semantic comparison off the
    /// full-text copy path.
    fn chain_eq(left: &Self, right: &Self) -> bool {
        if left.len != right.len {
            return false;
        }
        let left_chunks = left.chunks_in_order();
        let right_chunks = right.chunks_in_order();
        let mut left_index = 0usize;
        let mut left_offset = 0usize;
        let mut right_index = 0usize;
        let mut right_offset = 0usize;
        loop {
            while left_index < left_chunks.len() && left_offset == left_chunks[left_index].len() {
                left_index += 1;
                left_offset = 0;
            }
            while right_index < right_chunks.len()
                && right_offset == right_chunks[right_index].len()
            {
                right_index += 1;
                right_offset = 0;
            }
            if left_index == left_chunks.len() || right_index == right_chunks.len() {
                return left_index == left_chunks.len() && right_index == right_chunks.len();
            }
            let left_run = &left_chunks[left_index][left_offset..];
            let right_run = &right_chunks[right_index][right_offset..];
            let take = left_run.len().min(right_run.len());
            if left_run.as_bytes()[..take] != right_run.as_bytes()[..take] {
                return false;
            }
            left_offset += take;
            right_offset += take;
        }
    }

    /// The tail of the observed text, at most `max_bytes` bytes, starting on a UTF-8 boundary.
    ///
    /// Only the chunks nearest the tip are read, so a live "latest bytes" projection never copies a
    /// long response.
    pub fn suffix(&self, max_bytes: usize) -> String {
        let want = max_bytes.min(self.len);
        if want == 0 {
            return String::new();
        }
        let mut chunks: Vec<&str> = Vec::new();
        let mut collected = 0usize;
        let mut node = self;
        loop {
            let chunk = node.chunk.as_ref();
            if !chunk.is_empty() {
                chunks.push(chunk);
                collected += chunk.len();
            }
            if collected >= want {
                break;
            }
            match node.prefix.as_deref() {
                Some(prefix) => node = prefix,
                None => break,
            }
        }
        chunks.reverse();
        let text: String = chunks.into_iter().collect();
        let mut start = text.len().saturating_sub(want);
        while start < text.len() && !text.is_char_boundary(start) {
            start += 1;
        }
        text[start..].to_owned()
    }

    /// The last non-empty line of the observed text, bounded to `max_bytes`.
    ///
    /// Only the tail chunks are read and a longer line is truncated on a UTF-8 boundary, so a
    /// latest-line label never copies the whole observed text.
    pub fn last_line(&self, max_bytes: usize) -> Option<String> {
        let tail = self.suffix(max_bytes);
        tail.lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(str::to_owned)
    }

    /// Increment to deliver relative to `baseline`, verified against the shared prefix chain.
    ///
    /// The baseline's own block must still be an ancestor of `block`; walking that chain proves the
    /// prefix was neither replaced nor reset, so a consumer never appends to a body that changed
    /// identity under the same item.
    pub fn increment_since(block: &Arc<Self>, baseline: &ContentBaseline) -> ContentIncrement {
        let mut node = block.clone();
        let mut chunks: Vec<Arc<str>> = Vec::new();
        loop {
            if Arc::ptr_eq(&node, &baseline.block) {
                break;
            }
            chunks.push(node.chunk.clone());
            match node.prefix.clone() {
                Some(prefix) => node = prefix,
                None => return ContentIncrement::Replace(block.text()),
            }
        }
        if chunks.is_empty() {
            return ContentIncrement::Current;
        }
        let mut text = String::with_capacity(chunks.iter().map(|chunk| chunk.len()).sum::<usize>());
        for chunk in chunks.iter().rev() {
            text.push_str(chunk.as_ref());
        }
        ContentIncrement::Append(text)
    }

    /// Existing shared block holding exactly the first `max_bytes` of the observed text.
    ///
    /// A block already within budget is returned unchanged. Otherwise the walk picks the deepest
    /// shared node whose observed length fits the budget and appends only the one partial chunk that
    /// follows it, so bounding a preview reuses the shared prefix instead of re-materializing the
    /// whole text. The returned count is the bytes kept, always ending on a UTF-8 boundary.
    pub fn prefix_at(block: &Arc<Self>, max_bytes: usize) -> (Arc<Self>, usize) {
        if block.len <= max_bytes {
            return (block.clone(), block.len);
        }
        let mut chain: Vec<Arc<ContentBlock>> = Vec::new();
        let mut node = block.clone();
        loop {
            let next = node.prefix.clone();
            chain.push(node);
            match next {
                Some(prefix) => node = prefix,
                None => break,
            }
        }
        // `chain[0]` is the tip and `chain.last()` is the root; content runs root -> tip.
        let mut base_index = chain.len();
        for (index, candidate) in chain.iter().enumerate() {
            if candidate.len <= max_bytes {
                base_index = index;
                break;
            }
        }
        if base_index == chain.len() {
            // The budget is smaller than the first chunk: keep a prefix of the root chunk alone.
            let root = &chain[chain.len() - 1];
            let end = bounded_char_len(&root.chunk, max_bytes);
            return (
                ContentBlock::append(&ContentBlock::empty(), &root.chunk[..end]),
                end,
            );
        }
        let base = &chain[base_index];
        if base.len == max_bytes {
            return (base.clone(), max_bytes);
        }
        // The chunk that follows `base` is held by its child, one step back toward the tip.
        let child = &chain[base_index - 1];
        let end = bounded_char_len(&child.chunk, max_bytes - base.len);
        let kept = base.len + end;
        (ContentBlock::append(base, &child.chunk[..end]), kept)
    }

    /// Bytes of the observed text in `[start, start + max_bytes)`, on UTF-8 boundaries.
    ///
    /// Returns the text and its exclusive end offset, which is always a UTF-8 boundary of the
    /// observed text and never exceeds `start + max_bytes`. Only the chunks that intersect the
    /// range are read, so a bounded detail block never materializes the whole prefix or the whole
    /// remaining text first. `None` when `start` lies past the observed length or inside a code
    /// point, so a misaligned continuation is reported instead of panicking.
    pub fn range(&self, start: usize, max_bytes: usize) -> Option<(String, usize)> {
        if start > self.len || max_bytes == 0 {
            return None;
        }
        let limit = start.saturating_add(max_bytes).min(self.len);
        if start == limit {
            return Some((String::new(), start));
        }
        let mut chunks: Vec<&str> = Vec::new();
        let mut node = self;
        loop {
            let node_start = node.prefix.as_deref().map_or(0, ContentBlock::len);
            let node_end = node_start.saturating_add(node.chunk.len());
            if node_end > start && node_start < limit {
                let from = start.saturating_sub(node_start);
                // Every chunk starts on a boundary of the observed text; an interior offset must
                // be proven to be one before the slice is taken.
                if from > 0 && !node.chunk.is_char_boundary(from) {
                    return None;
                }
                let mut to = limit.saturating_sub(node_start).min(node.chunk.len());
                while to > from && !node.chunk.is_char_boundary(to) {
                    to -= 1;
                }
                if to > from {
                    chunks.push(&node.chunk[from..to]);
                }
            }
            match node.prefix.as_deref() {
                Some(prefix) => node = prefix,
                None => break,
            }
        }
        if chunks.is_empty() {
            // A non-empty range must advance; an empty result would invite an endless continuation.
            return None;
        }
        chunks.reverse();
        let text: String = chunks.concat();
        let end = start.saturating_add(text.len());
        Some((text, end))
    }

    /// Length of the observed prefix when `text` starts with exactly the whole observed text.
    ///
    /// Comparison walks the shared chain instead of materializing the observed text, so re-sending
    /// the provider's authoritative body does not copy the text that was already observed.
    fn extended_prefix(&self, text: &str) -> Option<usize> {
        let observed = self.len;
        if text.len() < observed {
            return None;
        }
        let mut node = self;
        loop {
            let start = node.prefix.as_deref().map_or(0, ContentBlock::len);
            if text.get(start..node.len) != Some(&*node.chunk) {
                return None;
            }
            match node.prefix.as_deref() {
                Some(prefix) => node = prefix,
                None => break,
            }
        }
        Some(observed)
    }
}

/// Largest byte length no greater than `max_bytes` that ends on a UTF-8 boundary of `text`.
fn bounded_char_len(text: &str, max_bytes: usize) -> usize {
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

impl Drop for ContentBlock {
    fn drop(&mut self) {
        // Break the shared prefix chain iteratively; a recursive drop would recurse once per
        // observed delta and overflow the stack for a long response.
        let mut next = self.prefix.take();
        while let Some(node) = next {
            match Arc::try_unwrap(node) {
                Ok(mut node) => next = node.prefix.take(),
                Err(_shared) => break,
            }
        }
    }
}

impl PartialEq for ContentBlock {
    fn eq(&self, other: &Self) -> bool {
        // Compare through the shared prefix chain and never through `text()`: this runs on hot
        // validation paths (for example an identical revision re-published), and materializing both
        // full bodies would reintroduce the per-token full copy this representation removes.
        self.len == other.len && (std::ptr::eq(self, other) || Self::chain_eq(self, other))
    }
}

impl Eq for ContentBlock {}

impl fmt::Debug for ContentBlock {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ContentBlock")
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

impl Serialize for ContentBlock {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text())
    }
}

impl<'de> Deserialize<'de> for ContentBlock {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(Self {
            chunk: Arc::from(text.as_str()),
            prefix: None,
            len: text.len(),
        })
    }
}

/// One live observation: a stable identity with a monotonic content version and a shared block.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedPart {
    identity: ObservedPartIdentity,
    /// Live item boundary only. History owns durable member outcomes.
    #[serde(skip)]
    ended: bool,
    version: u64,
    content: Arc<ContentBlock>,
}

impl ObservedPart {
    /// First observation of one identity; content starts empty and the version starts at zero.
    pub fn new(identity: ObservedPartIdentity) -> Self {
        Self {
            identity,
            ended: false,
            version: 0,
            content: ContentBlock::empty(),
        }
    }

    /// The provider has ended this item, even if this request is still streaming.
    pub fn has_ended(&self) -> bool {
        self.ended
    }

    /// Retain the accepted content for history and steering without claiming it is still live.
    #[must_use]
    pub fn ended(mut self) -> Self {
        self.ended = true;
        self
    }

    /// Stable identity this observation belongs to.
    pub fn identity(&self) -> &ObservedPartIdentity {
        &self.identity
    }

    /// Content version, advanced by every observation of this identity.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Shared immutable content block; cloning it is a pointer clone.
    pub fn content(&self) -> &Arc<ContentBlock> {
        &self.content
    }

    /// Bytes currently observed for this identity.
    pub fn len(&self) -> usize {
        self.content.len()
    }

    /// Reports whether no content has been observed for this identity yet.
    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    /// Complete text observed for this identity.
    pub fn text(&self) -> String {
        self.content.text()
    }

    /// Bytes observed after `delivered_bytes` of this identity's text.
    ///
    /// Returns `None` for an out-of-range or non-boundary offset. The count alone does not prove the
    /// prefix still belongs to this body; use [`ObservedPart::increment_since`] to verify a
    /// consumer's baseline.
    pub fn suffix_since(&self, delivered_bytes: usize) -> Option<String> {
        self.content.suffix_since(delivered_bytes)
    }

    /// Records the whole currently observed text as a verifiable consumer baseline.
    pub fn baseline(&self) -> ContentBaseline {
        ContentBlock::baseline(&self.content)
    }

    /// Increment to deliver relative to `baseline`, verified against the shared prefix chain.
    ///
    /// A baseline whose block is no longer an ancestor — for example after
    /// [`ObservedPart::authorized`] replaced the body under the same identity — reports
    /// [`ContentIncrement::Replace`] instead of appending new bytes to the stale text.
    pub fn increment_since(&self, baseline: &ContentBaseline) -> ContentIncrement {
        ContentBlock::increment_since(&self.content, baseline)
    }

    /// Part discriminator of a provider item observation; `None` for an aggregate observation.
    pub fn presentation_part(&self) -> Option<PresentationPart> {
        match &self.identity {
            ObservedPartIdentity::Aggregate { .. } => None,
            ObservedPartIdentity::Provider(identity) => Some(identity.presentation_part()),
        }
    }

    /// Same identity observing `delta` appended; the content version advances by one.
    pub fn appended(&self, delta: &str) -> Self {
        if delta.is_empty() {
            return self.clone();
        }
        Self {
            identity: self.identity.clone(),
            ended: self.ended,
            version: self.version.saturating_add(1),
            content: ContentBlock::append(&self.content, delta),
        }
    }

    /// Same identity whose content becomes the provider's authoritative text for this part.
    ///
    /// Text that extends what was already observed keeps the shared prefix and appends only the
    /// missing bytes; anything else replaces the observed text instead of keeping two sources. The
    /// comparison walks the shared chain, so this boundary never materializes the observed text just
    /// to compare it, and a caller that repeats the same authoritative body is a no-op.
    pub fn authorized(&self, text: &str) -> Self {
        match self.content.extended_prefix(text) {
            Some(observed) => {
                let missing = &text[observed..];
                if missing.is_empty() {
                    return self.clone();
                }
                Self {
                    identity: self.identity.clone(),
                    ended: self.ended,
                    version: self.version.saturating_add(1),
                    content: ContentBlock::append(&self.content, missing),
                }
            }
            None => Self {
                identity: self.identity.clone(),
                ended: self.ended,
                version: self.version.saturating_add(1),
                content: ContentBlock::from_text(text),
            },
        }
    }

    /// Same identity and content carrying provider metadata learned after streaming started.
    ///
    /// The output index and item kind are not part of the identity, so a late value only completes
    /// the metadata of the existing observation and never starts a second part or rewrites the
    /// observed body. A `None` argument keeps the value already known.
    pub fn with_metadata(
        &self,
        output_index: Option<u32>,
        item_kind: Option<ObservedItemKind>,
    ) -> Self {
        let ObservedPartIdentity::Provider(identity) = &self.identity else {
            return self.clone();
        };
        let output_index = output_index.or(identity.output_index);
        let item_kind = item_kind.unwrap_or(identity.item_kind);
        if output_index == identity.output_index && item_kind == identity.item_kind {
            return self.clone();
        }
        Self {
            ended: self.ended,
            identity: ObservedPartIdentity::Provider(ProviderPartIdentity {
                output_index,
                item_kind,
                ..identity.clone()
            }),
            version: self.version,
            content: self.content.clone(),
        }
    }
}

/// Number of live observations held in one shared chunk of [`ModelParts`].
///
/// A chunk is the unit one live edit reproduces: an edit copies at most the chunk its identity lands
/// in, so keeping a held snapshot immutable no longer costs the whole list.
const MODEL_PARTS_CHUNK: usize = 64;

/// Identity of an immutable filled prefix, without retaining its observations.
///
/// Any mutable access to the filled index dissociates this weak identity through
/// `Arc::make_mut`, including replacement of an earlier part with the same length.
#[derive(Debug, Clone)]
pub struct ModelPartsPrefix(std::sync::Weak<Vec<Arc<[ObservedPart]>>>);

impl PartialEq for ModelPartsPrefix {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}
impl Eq for ModelPartsPrefix {}

/// The live observations of one request, shared in immutable fixed-size chunks.
///
/// The list keeps its observations in chunks a snapshot shares, and holds the one chunk still being
/// appended to on its own. Appending or updating one observation therefore reproduces at most the
/// chunk it lands in, plus the small chunk index when the edit lands in an already-filled chunk (or
/// when the still-growing chunk rolls over into one) — so a consumer that still holds an earlier
/// frame keeps exactly the observations it saw without the producer re-copying every part on each
/// event. A chunk an edit does not touch is never reproduced, and the chunk index is a pointer array
/// with one entry per chunk, far smaller than the observations it indexes.
///
/// This is the container handed to [`ModelProgressSender::edit_parts`] and read back through
/// [`ModelProgress::parts`]. It is an implementation detail of the snapshot: iteration, indexing,
/// length and the serialized shape are those of a plain ordered list of [`ObservedPart`].
#[derive(Debug, Clone, Default)]
pub struct ModelParts {
    /// Full chunks of exactly one chunk's worth of observations, in order.
    filled: Arc<Vec<Arc<[ObservedPart]>>>,
    /// The observations after `filled`.
    ///
    /// Never longer than one chunk; once it holds a full chunk's worth, the next append moves it
    /// into `filled` and starts a new tail.
    tail: Arc<Vec<ObservedPart>>,
}

impl ModelParts {
    /// Splits one owned part list into shared chunks.
    fn from_vec(parts: Vec<ObservedPart>) -> Self {
        let mut filled = Vec::with_capacity(parts.len() / MODEL_PARTS_CHUNK);
        let mut tail = Vec::with_capacity(MODEL_PARTS_CHUNK);
        for part in parts {
            tail.push(part);
            if tail.len() == MODEL_PARTS_CHUNK {
                let chunk = std::mem::take(&mut tail).into_boxed_slice();
                filled.push(Arc::<[ObservedPart]>::from(chunk));
            }
        }
        Self {
            filled: Arc::new(filled),
            tail: Arc::new(tail),
        }
    }

    /// Number of observations currently in the list.
    pub fn len(&self) -> usize {
        self.filled.len() * MODEL_PARTS_CHUNK + self.tail.len()
    }

    /// Reports whether the list holds no observation.
    pub fn is_empty(&self) -> bool {
        self.filled.is_empty() && self.tail.is_empty()
    }

    /// The shared filled-prefix identity and its exclusive end position.
    ///
    /// Tail edits preserve this prefix. Editing a filled part, retaining parts,
    /// replacing the list or promoting another full chunk invalidates it. The
    /// returned identity keeps no body or chunk alive and is never serialized.
    pub fn stable_prefix(&self) -> (ModelPartsPrefix, usize) {
        (
            ModelPartsPrefix(Arc::downgrade(&self.filled)),
            self.filled.len() * MODEL_PARTS_CHUNK,
        )
    }

    /// The observation at `index`, or `None` when the list is shorter.
    pub fn get(&self, index: usize) -> Option<&ObservedPart> {
        let filled = self.filled.len() * MODEL_PARTS_CHUNK;
        if index < filled {
            self.filled
                .get(index / MODEL_PARTS_CHUNK)?
                .get(index % MODEL_PARTS_CHUNK)
        } else {
            self.tail.get(index - filled)
        }
    }

    /// Iterates the observations in list order; the iterator is double-ended.
    pub fn iter(&self) -> ModelPartsIter<'_> {
        ModelPartsIter {
            parts: self,
            front: 0,
            back: self.len(),
        }
    }

    /// Appends one observation to the end of the list.
    ///
    /// Only this method grows the list, so the indices already handed out stay stable. It touches
    /// the tail chunk, and the chunk index only when the tail fills and becomes a shared chunk.
    pub fn push(&mut self, part: ObservedPart) {
        if self.tail.len() == MODEL_PARTS_CHUNK {
            let full = std::mem::take(Arc::make_mut(&mut self.tail)).into_boxed_slice();
            Arc::make_mut(&mut self.filled).push(Arc::<[ObservedPart]>::from(full));
        }
        Arc::make_mut(&mut self.tail).push(part);
    }

    /// Keeps only the observations the predicate accepts, preserving list order.
    pub fn retain(&mut self, mut keep: impl FnMut(&ObservedPart) -> bool) {
        let kept = self.iter().filter(|part| keep(part)).cloned().collect();
        *self = Self::from_vec(kept);
    }

    /// The observation at `index` for in-place editing, or `None` when the list is shorter.
    ///
    /// Editing one observation reproduces only the chunk it belongs to, plus the chunk index when it
    /// belongs to an already-filled chunk; every other chunk stays shared with the snapshots that
    /// already hold it.
    fn get_mut(&mut self, index: usize) -> Option<&mut ObservedPart> {
        let filled = self.filled.len() * MODEL_PARTS_CHUNK;
        if index < filled {
            let chunk = Arc::make_mut(&mut self.filled).get_mut(index / MODEL_PARTS_CHUNK)?;
            Arc::make_mut(chunk).get_mut(index % MODEL_PARTS_CHUNK)
        } else {
            Arc::make_mut(&mut self.tail).get_mut(index - filled)
        }
    }
}

/// Double-ended iterator over the observations of a [`ModelParts`].
#[derive(Debug, Clone)]
pub struct ModelPartsIter<'a> {
    parts: &'a ModelParts,
    front: usize,
    back: usize,
}

impl<'a> Iterator for ModelPartsIter<'a> {
    type Item = &'a ObservedPart;

    fn next(&mut self) -> Option<Self::Item> {
        if self.front == self.back {
            return None;
        }
        let parts = self.parts;
        let index = self.front;
        self.front += 1;
        parts.get(index)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.back - self.front;
        (remaining, Some(remaining))
    }
}

impl DoubleEndedIterator for ModelPartsIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.front == self.back {
            return None;
        }
        let parts = self.parts;
        self.back -= 1;
        parts.get(self.back)
    }
}

impl ExactSizeIterator for ModelPartsIter<'_> {}

impl<'a> IntoIterator for &'a ModelParts {
    type Item = &'a ObservedPart;
    type IntoIter = ModelPartsIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl std::ops::Index<usize> for ModelParts {
    type Output = ObservedPart;

    fn index(&self, index: usize) -> &Self::Output {
        self.get(index).expect("model part index out of range")
    }
}

impl std::ops::IndexMut<usize> for ModelParts {
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        self.get_mut(index).expect("model part index out of range")
    }
}

impl Serialize for ModelParts {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for ModelParts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<ObservedPart>::deserialize(deserializer).map(Self::from_vec)
    }
}

/// Bounded authoritative live observation of the current request, separate from committed output.
///
/// The snapshot holds at most one current entry per reserved observation identity, and every entry
/// shares its immutable content block with the observations before it. A slow observer coalesces
/// through the watch channel and still reads the newest authoritative text: it recovers the part of
/// the text it has not delivered yet from the block — verified with
/// [`ObservedPart::increment_since`] against the shared prefix lineage — instead of replaying a
/// delta queue, and it never has to re-encode the text while the response is streaming.
/// Materializing the text happens once, at the boundary that encodes a failure receipt.
///
/// The part list lives in the shared chunked container [`ModelParts`]: the producer owns the only
/// live snapshot and edits it in place while the watch still holds its only reference, and the
/// moment an observer has cloned a snapshot the producer only reproduces the chunk the edit lands in
/// (plus the chunk index when that chunk is already filled), so that snapshot keeps the parts it saw
/// without the whole list being copied.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProgress {
    /// Monotonic version of the whole observation; the newest published snapshot wins.
    #[serde(default)]
    version: u64,
    #[serde(default, skip_serializing_if = "ModelParts::is_empty")]
    parts: ModelParts,
    #[serde(default)]
    observation: ModelObservation,
    /// Typed live accounting for the current attempt. This never crosses a durable serialization
    /// boundary: authoritative accounting is folded from the terminal attempt outcome instead.
    #[serde(skip)]
    usage: Option<ModelUsageObservation>,
    /// The current generation's live measurement was withdrawn.
    ///
    /// A failed, cancelled or exhausted attempt produces no speed sample, so its live usage and
    /// response time stay unusable until [`ModelProgressSender::begin_recovery`] starts the next
    /// generation. Content, failed observations and terminal receipts are not affected: this flag
    /// only stops the withdrawn measurement from being republished.
    #[serde(skip)]
    usage_closed: bool,
}

/// Whether an observed usage value is still a best-effort preview or a terminal fact.
///
/// Core currently exposes only `Live` through [`ModelProgress`]. `Authoritative` is retained in the
/// type so conversion code cannot silently treat a terminal value as a preview if a future owner
/// carries the typed state across its terminal handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelUsageObservationState {
    Live,
    Authoritative,
}

/// Non-persistent, typed usage observation for one stable model attempt.
///
/// Missing counters remain `None`: a provider must report a usable counter before the adapter can
/// expose it. `observation_sequence` advances only when one of the known values or the state
/// changes, allowing downstream projections to reject stale/coalesced observations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageObservation {
    pub turn_id: String,
    pub attempt_id: String,
    pub completion_tokens: Option<u64>,
    /// 本次观察代次起点的单调总响应耗时；透明重试换代时从零重新计时。
    pub response_millis: Option<u64>,
    pub latest_context_tokens: Option<u64>,
    pub state: ModelUsageObservationState,
    pub observation_sequence: u64,
}

impl ModelUsageObservation {
    fn live(turn_id: &str, attempt_id: &str) -> Self {
        Self {
            turn_id: turn_id.to_owned(),
            attempt_id: attempt_id.to_owned(),
            completion_tokens: None,
            response_millis: None,
            latest_context_tokens: None,
            state: ModelUsageObservationState::Live,
            observation_sequence: 0,
        }
    }

    /// 丢弃上一代次的用量与计时，同时保持观察序号与版本单调。
    ///
    /// 每个代次都有独立的单调时钟起点，因此不能沿用上一代次的高水位；序号只前进不后退，
    /// 消费方仍然能按序号识别这次换代后的新观察。
    fn begin_next_generation(&mut self) {
        self.completion_tokens = None;
        self.response_millis = None;
        self.latest_context_tokens = None;
        self.observation_sequence = self.observation_sequence.saturating_add(1);
    }
}

/// Receipt of transparent recovery inside one prepared call, never canonical model input.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelObservation {
    #[serde(default)]
    pub generation: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<FailedModelObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<ModelRecoveryStatus>,
}

/// A safely abandoned observation. Shared parts keep their original provider identities.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedModelObservation {
    pub generation: u32,
    pub parts: ModelParts,
    pub message: Arc<str>,
    /// A request preparation failure had no inference output in this generation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preparation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<OpaquePayload>,
}

/// Provider-neutral recovery phase; only the adapter owns replay policy and retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelRecoveryPhase {
    Repairing,
    Waiting,
    Retrying,
    Recovered,
    Exhausted,
    Failed,
    Cancelled,
}

/// Additional live presentation metadata attached to [`ModelRecoveryStatus`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelRecoveryMeta {
    pub transport: Option<String>,
    pub fallback_transport: Option<String>,
    pub reason_kind: Option<ModelConnectionReasonKind>,
    pub started_at_ms: Option<i64>,
    pub retry_after_ms: Option<u64>,
}

/// Persistent status, so watch coalescing cannot lose a retry boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRecoveryStatus {
    pub phase: ModelRecoveryPhase,
    pub retry: u32,
    pub max_retries: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_transport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_kind: Option<ModelConnectionReasonKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

/// Bounded recovery observation refused a producer's transition.
#[derive(Debug, thiserror::Error)]
#[error("model recovery observation limit reached")]
pub struct ModelObservationLimit;

impl From<ModelObservation> for ModelProgress {
    fn from(observation: ModelObservation) -> Self {
        Self {
            observation,
            ..Self::default()
        }
    }
}

impl ModelProgress {
    /// Creates an empty live progress snapshot for one stable turn/attempt identity.
    ///
    /// Runtime owners normally receive this shape from [`ModelProgressSender::channel`]. The
    /// constructor is also useful to adapters that need to seed a sender before their first event;
    /// it does not create a durable or detached identity by itself.
    pub fn live(turn_id: impl Into<String>, attempt_id: impl Into<String>) -> Self {
        let turn_id = turn_id.into();
        let attempt_id = attempt_id.into();
        Self {
            usage: Some(ModelUsageObservation::live(&turn_id, &attempt_id)),
            ..Self::default()
        }
    }

    /// Snapshot of the current observations at one monotonic version.
    pub fn new(version: u64, parts: Vec<ObservedPart>) -> Self {
        Self {
            version,
            parts: ModelParts::from_vec(parts),
            observation: ModelObservation::default(),
            ..Self::default()
        }
    }

    /// Monotonic version of this observation snapshot.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Current observations, at most one entry per identity.
    ///
    /// The returned container shares its unchanged chunks with every snapshot that has not edited
    /// them, so cloning a snapshot is a pointer copy rather than a copy of every part.
    pub fn parts(&self) -> &ModelParts {
        &self.parts
    }

    /// Parts still streaming in this generation. Completed items remain in [Self::parts]
    /// for the reliable history and for decisions about already observed content.
    pub fn streaming_parts(&self) -> impl DoubleEndedIterator<Item = &ObservedPart> {
        self.parts.iter().filter(|part| !part.has_ended())
    }

    /// Recovery facts retained in live snapshots and final producer receipts.
    pub fn observation(&self) -> &ModelObservation {
        &self.observation
    }

    /// Current non-persistent usage observation, if this progress belongs to a live Thread attempt.
    pub fn usage_observation(&self) -> Option<&ModelUsageObservation> {
        self.usage.as_ref()
    }

    /// Removes the live measurement from this snapshot, keeping content and observations.
    ///
    /// The Thread owner publishes cancelled or closing attempts through this so a consumer never
    /// receives a speed sample for an attempt that is being stopped; the withdrawn pair makes the
    /// readout fall back to the canonical sample instead of pairing pre-failure tokens with a
    /// failure timestamp.
    pub fn withdraw_live_usage(&mut self) {
        self.clear_live_measurement();
    }

    /// Clears the measured pair in place without touching content or failure observations.
    fn clear_live_measurement(&mut self) {
        let Some(observation) = self.usage.as_mut() else {
            return;
        };
        observation.completion_tokens = None;
        observation.response_millis = None;
        observation.latest_context_tokens = None;
        observation.observation_sequence = observation.observation_sequence.saturating_add(1);
    }

    /// Returns this replacement as a member of an already closed generation.
    ///
    /// The withdrawn measurement stays withdrawn, and the replacement cannot rewind the version or
    /// the observation sequence the closed generation already published; only
    /// [`ModelProgressSender::begin_recovery`] opens the next generation.
    fn into_closed_generation(mut self, closed: &Self) -> Self {
        self.usage_closed = true;
        self.withdraw_live_usage();
        self.version = self.version.max(closed.version.saturating_add(1));
        if let (Some(replacement), Some(withdrawn)) = (self.usage.as_mut(), closed.usage.as_ref()) {
            replacement.observation_sequence = replacement
                .observation_sequence
                .max(withdrawn.observation_sequence.saturating_add(1));
        }
        self
    }

    /// Reports whether no part has been observed yet.
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
            && self.observation.failed.is_empty()
            && self.observation.recovery.is_none()
    }

    /// Number of currently observed identities.
    pub fn len(&self) -> usize {
        self.parts.len()
    }

    /// Current observation of one provider item part, if it is still in this preview.
    pub fn observed_part(&self, item_id: &str, part: PresentationPart) -> Option<&ObservedPart> {
        self.parts
            .iter()
            .find(|observed| match observed.identity() {
                ObservedPartIdentity::Provider(identity) => {
                    identity.item_id.as_ref() == item_id && identity.presentation_part() == part
                }
                ObservedPartIdentity::Aggregate { .. } => false,
            })
    }

    /// Current aggregate observation of one channel, if the adapter streams without item boundaries.
    pub fn channel(&self, channel: AggregateChannel) -> Option<&ObservedPart> {
        self.parts.iter().find(|observed| {
            matches!(
                observed.identity(),
                ObservedPartIdentity::Aggregate { channel: observed } if *observed == channel
            )
        })
    }
}

/// Synchronous local retention budget for one model invocation.
///
/// A refusal must be returned before the producer retains or publishes the rejected output.
pub trait ModelOutputBudget: fmt::Debug + Send + Sync {
    fn limit(&self) -> u64;
    fn charged(&self) -> u64;
    fn charge(&self, accepted_bytes: u64) -> Result<(), ModelOutputError>;
}

pub type ModelOutputError = Box<dyn std::error::Error + Send + Sync>;

/// Best-effort transport observations. A consumer must not delay the model call.
pub trait ModelTelemetry: fmt::Debug + Send + Sync {
    fn publish(&self, transport_attempt: u32, elapsed_ms: u64, observation: ApiStatsObservation);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiStatsObservation {
    Connecting,
    Submitted,
    FirstOutput(ApiFirstOutput),
    Usage { totals: ModelUsage, terminal: bool },
    Finished(ApiAttemptOutcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiFirstOutput {
    Incremental,
    CompletedToolInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiAttemptOutcome {
    Succeeded,
    Failed,
    Cancelled,
}

/// Single ordered stream port for one model invocation: carries coalescing live previews,
/// recovery staging, output budgeting, telemetry, and optional reliable member admission.
#[derive(Debug, Clone)]
pub struct ModelStreamSender {
    telemetry: Option<Arc<dyn ModelTelemetry>>,
    sender: tokio::sync::watch::Sender<ModelProgress>,
    output: Arc<dyn ModelOutputBudget>,
    observer: Option<Arc<dyn ModelMemberObserver>>,
    context_recovery: Option<ModelContextRecovery>,
    call_port: Option<ModelCallPort>,
}

#[derive(Debug)]
struct DetachedModelOutput {
    limit: u64,
    charged: std::sync::Mutex<u64>,
}

impl ModelOutputBudget for DetachedModelOutput {
    fn limit(&self) -> u64 {
        self.limit
    }

    fn charged(&self) -> u64 {
        *self
            .charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn charge(&self, accepted_bytes: u64) -> Result<(), ModelOutputError> {
        let mut charged = self
            .charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if accepted_bytes > self.limit {
            return Err(Box::new(std::io::Error::other(format!(
                "model output exceeded the reliable budget: retained {charged} bytes of {}; the next {} bytes were not retained",
                self.limit,
                accepted_bytes - *charged,
            ))));
        }
        *charged = (*charged).max(accepted_bytes);
        Ok(())
    }
}

impl ModelStreamSender {
    pub fn with_telemetry(mut self, telemetry: Arc<dyn ModelTelemetry>) -> Self {
        self.telemetry = Some(telemetry);
        self
    }

    pub fn with_member_observer(
        mut self,
        observer: impl ModelMemberObserver + 'static,
        context_recovery: Option<ModelContextRecovery>,
        call_port: Option<ModelCallPort>,
    ) -> Self {
        self.observer = Some(Arc::new(observer));
        self.context_recovery = context_recovery;
        self.call_port = call_port;
        self
    }

    /// Creates a detached stream port backed by a reliable member observer and explicit output
    /// budget (for compaction or tests that deliver reliable members without a live progress
    /// subscriber).
    pub fn for_members(
        output: Arc<dyn ModelOutputBudget>,
        observer: impl ModelMemberObserver + 'static,
        context_recovery: Option<ModelContextRecovery>,
        call_port: Option<ModelCallPort>,
    ) -> Self {
        let (sender, _) = tokio::sync::watch::channel(ModelProgress::default());
        Self {
            sender,
            telemetry: None,
            output,
            observer: Some(Arc::new(observer)),
            context_recovery,
            call_port,
        }
    }

    pub fn has_member_observer(&self) -> bool {
        self.observer.is_some()
    }

    pub fn context_recovery(&self) -> Option<&ModelContextRecovery> {
        self.context_recovery.as_ref()
    }

    /// The registered settlement capability of this call, independent of content delivery.
    pub fn call_port(&self) -> Option<&ModelCallPort> {
        self.call_port.as_ref()
    }

    pub async fn start(
        &self,
        generation: u32,
        identity: ObservedPartIdentity,
        cancellation: Option<&CancellationToken>,
    ) -> Result<(), ModelMemberError> {
        let Some(observer) = &self.observer else {
            return Ok(());
        };
        observer
            .admit(
                ModelMemberObservation::Started {
                    generation,
                    identity,
                },
                cancellation,
            )
            .await
    }

    pub async fn content_available(
        &self,
        generation: u32,
        identity: ObservedPartIdentity,
        cancellation: Option<&CancellationToken>,
    ) -> Result<(), ModelMemberError> {
        let Some(observer) = &self.observer else {
            return Ok(());
        };
        observer
            .admit(
                ModelMemberObservation::ContentAvailable {
                    generation,
                    identity,
                },
                cancellation,
            )
            .await
    }

    pub async fn submit(
        &self,
        generation: u32,
        member_id: String,
        payload: OpaquePayload,
        cancellation: Option<&CancellationToken>,
    ) -> Result<(), ModelMemberError> {
        let Some(observer) = &self.observer else {
            return Ok(());
        };
        observer
            .admit(
                ModelMemberObservation::Completed {
                    generation,
                    member_id,
                    payload,
                },
                cancellation,
            )
            .await
    }

    pub async fn connection(
        &self,
        fact: ModelConnectionFact,
        cancellation: Option<&CancellationToken>,
    ) -> Result<(), ModelMemberError> {
        let Some(observer) = &self.observer else {
            return Ok(());
        };
        observer
            .admit(ModelMemberObservation::Connection(fact), cancellation)
            .await
    }

    pub fn api_telemetry(&self) -> Option<&Arc<dyn ModelTelemetry>> {
        self.telemetry.as_ref()
    }

    /// Creates a detached producer observation when no owner subscribes to live updates.
    /// Final receipts still retain the same recovery facts.
    pub fn detached(output_limit: u64) -> Self {
        let (sender, _) = tokio::sync::watch::channel(ModelProgress::default());
        Self {
            sender,
            telemetry: None,
            output: Arc::new(DetachedModelOutput {
                limit: output_limit,
                charged: Default::default(),
            }),
            observer: None,
            context_recovery: None,
            call_port: None,
        }
    }

    /// Output already charged by this call, including abandoned generations.
    pub fn charged_output(&self) -> u64 {
        self.output.charged()
    }

    /// Atomically retires the current observation and starts its next generation.
    /// The bounded latest snapshot retains every failed boundary, even without a live consumer.
    /// The retired generation's live usage preview is cleared as well: the retried attempt measures
    /// its own response time and token counts from empty.
    ///
    /// # Errors
    /// Refuses exhausted or unbounded recovery policies; it never drops earlier observations.
    pub fn begin_recovery(
        &self,
        max_retries: u32,
        message: Arc<str>,
    ) -> Result<(), ModelObservationLimit> {
        let latest = self.latest();
        let observation = latest.observation();
        let retry = observation
            .recovery
            .as_ref()
            .map_or(observation.generation, |status| status.retry)
            .saturating_add(1);
        self.stage_recovery(
            max_retries,
            retry,
            message,
            None,
            ModelRecoveryPhase::Waiting,
        )?;
        self.start_recovery_send();
        Ok(())
    }

    /// Records the failed generation and actual recovery phase before any new transport attempt.
    pub fn stage_recovery(
        &self,
        max_retries: u32,
        retry: u32,
        message: Arc<str>,
        recovery: Option<OpaquePayload>,
        phase: ModelRecoveryPhase,
    ) -> Result<(), ModelObservationLimit> {
        self.stage_recovery_inner(
            max_retries,
            retry,
            message,
            recovery,
            phase,
            false,
            ModelRecoveryMeta::default(),
        )
    }

    /// Records the failed generation, recovery phase, and typed live metadata before retrying.
    pub fn stage_recovery_with_meta(
        &self,
        max_retries: u32,
        retry: u32,
        message: Arc<str>,
        recovery: Option<OpaquePayload>,
        phase: ModelRecoveryPhase,
        meta: ModelRecoveryMeta,
    ) -> Result<(), ModelObservationLimit> {
        self.stage_recovery_inner(max_retries, retry, message, recovery, phase, false, meta)
    }

    /// Records a failed preparation at the current generation without retiring inference parts.
    pub fn stage_preparation_recovery(
        &self,
        max_retries: u32,
        retry: u32,
        message: Arc<str>,
        recovery: Option<OpaquePayload>,
        phase: ModelRecoveryPhase,
    ) -> Result<(), ModelObservationLimit> {
        self.stage_recovery_inner(
            max_retries,
            retry,
            message,
            recovery,
            phase,
            true,
            ModelRecoveryMeta::default(),
        )
    }

    /// Records a failed preparation, recovery phase, and typed live metadata before retrying.
    pub fn stage_preparation_recovery_with_meta(
        &self,
        max_retries: u32,
        retry: u32,
        message: Arc<str>,
        recovery: Option<OpaquePayload>,
        phase: ModelRecoveryPhase,
        meta: ModelRecoveryMeta,
    ) -> Result<(), ModelObservationLimit> {
        self.stage_recovery_inner(max_retries, retry, message, recovery, phase, true, meta)
    }

    #[allow(clippy::too_many_arguments)]
    fn stage_recovery_inner(
        &self,
        max_retries: u32,
        retry: u32,
        message: Arc<str>,
        recovery: Option<OpaquePayload>,
        phase: ModelRecoveryPhase,
        preparation: bool,
        meta: ModelRecoveryMeta,
    ) -> Result<(), ModelObservationLimit> {
        let mut result = Ok(());
        self.sender.send_modify(|progress| {
            let observation = &mut progress.observation;
            // A producer chooses its own retry policy, within a fixed resident metadata bound.
            if max_retries > 32
                || retry == 0
                || retry > max_retries
                || observation.generation >= max_retries
                || observation
                    .recovery
                    .as_ref()
                    .is_some_and(|status| retry <= status.retry)
                || (!preparation
                    && observation.failed.iter().any(|failed| {
                        !failed.preparation && failed.generation == observation.generation
                    }))
                || !matches!(
                    phase,
                    ModelRecoveryPhase::Repairing | ModelRecoveryPhase::Waiting
                )
            {
                result = Err(ModelObservationLimit);
                return;
            }
            let summary_message = (!message.is_empty()).then(|| message.to_string());
            observation.failed.push(FailedModelObservation {
                generation: observation.generation,
                parts: if preparation {
                    ModelParts::default()
                } else {
                    std::mem::take(&mut progress.parts)
                },
                message,
                preparation,
                recovery,
            });
            let previous = observation.recovery.as_ref();
            let transport = previous
                .and_then(|prev| prev.transport.clone())
                .or(meta.transport);
            let fallback_transport = meta
                .fallback_transport
                .or_else(|| previous.and_then(|prev| prev.fallback_transport.clone()));
            let reason_kind = meta
                .reason_kind
                .or_else(|| previous.and_then(|prev| prev.reason_kind));
            let started_at_ms = previous
                .and_then(|prev| prev.started_at_ms)
                .or(meta.started_at_ms);
            observation.recovery = Some(ModelRecoveryStatus {
                phase,
                retry,
                max_retries,
                message: summary_message,
                transport,
                fallback_transport,
                reason_kind,
                started_at_ms,
                retry_after_ms: meta.retry_after_ms,
            });
            progress.version = progress.version.saturating_add(1);
        });
        result
    }

    /// Starts inference after recovery, advancing the generation if inference was abandoned.
    pub fn start_recovery_send(&self) {
        self.sender.send_if_modified(|progress| {
            let observation = &mut progress.observation;
            let Some(status) = observation.recovery.as_mut() else {
                return false;
            };
            if !matches!(
                status.phase,
                ModelRecoveryPhase::Waiting | ModelRecoveryPhase::Repairing
            ) {
                return false;
            }
            status.phase = ModelRecoveryPhase::Retrying;
            if observation
                .failed
                .iter()
                .any(|failed| !failed.preparation && failed.generation == observation.generation)
            {
                observation.generation += 1;
                // 新代次的响应时延与用量独立测量。
                if let Some(usage) = progress.usage.as_mut() {
                    usage.begin_next_generation();
                }
                progress.usage_closed = false;
            }
            progress.version = progress.version.saturating_add(1);
            true
        });
    }

    /// Updates the current recovery phase without changing the failed observations or generation.
    pub fn finish_recovery(&self, phase: ModelRecoveryPhase) {
        self.sender.send_if_modified(|progress| {
            let Some(status) = &mut progress.observation.recovery else {
                return false;
            };
            if status.phase == phase {
                return false;
            }
            status.phase = phase;
            progress.version = progress.version.saturating_add(1);
            true
        });
    }
    /// Creates the observation channel for one call that already holds its reliable output quota.
    pub fn channel(
        turn_id: &str,
        attempt_id: &str,
        output: Arc<dyn ModelOutputBudget>,
    ) -> (Self, tokio::sync::watch::Receiver<ModelProgress>) {
        let (sender, receiver) =
            tokio::sync::watch::channel(ModelProgress::live(turn_id, attempt_id));
        (
            Self {
                sender,
                telemetry: None,
                output,
                observer: None,
                context_recovery: None,
                call_port: None,
            },
            receiver,
        )
    }

    /// Charges the accepted total before the producer applies its next increment.
    pub fn charge_output(&self, accepted_bytes: u64) -> Result<(), ModelOutputError> {
        self.output.charge(accepted_bytes)
    }

    /// Reserved ceiling of this call's live output.
    pub fn output_limit(&self) -> Option<u64> {
        Some(self.output.limit())
    }

    /// Publishes the newest observation snapshot, replacing the previous one.
    ///
    /// A slow consumer therefore observes the latest authoritative text rather than a replayed
    /// delta queue, and publishing cannot advance a Thread context or grant execution authority.
    ///
    /// A replacement never reopens a closed generation: once the live measurement was withdrawn,
    /// only [`Self::begin_recovery`] gives the next generation its own preview, so seeding a fresh
    /// [`ModelProgress::live`] cannot resurrect the withdrawn pair. The version and the observation
    /// sequence therefore stay monotonic across the replacement instead of restarting at the
    /// replacement's own zero.
    ///
    /// The decision is taken inside the same watch write that installs the replacement, so it is
    /// linearized against [`Self::close_live_usage`] and [`Self::begin_recovery`]: whichever of them
    /// holds the write first, the latch this call reads is the one that is still current when the
    /// replacement becomes visible.
    pub fn publish(&self, replacement: ModelProgress) {
        self.sender.send_modify(move |current| {
            let next = if current.usage_closed {
                replacement.into_closed_generation(current)
            } else {
                replacement
            };
            *current = next;
        });
    }

    /// Publishes provider-confirmed partial usage without inventing missing counters.
    ///
    /// Known values are monotonic within the stable attempt identity: a later incomplete or smaller
    /// provider report cannot make a live preview regress. The sequence advances only when the
    /// preview actually changes, so a consumer can coalesce by semantic observation rather than by
    /// every provider event.
    pub fn observe_usage(
        &self,
        completion_tokens: Option<u64>,
        latest_context_tokens: Option<u64>,
    ) {
        self.sender.send_if_modified(|progress| {
            if progress.usage_closed {
                return false;
            }
            let Some(observation) = progress.usage.as_mut() else {
                return false;
            };
            let mut changed = false;
            if let Some(value) = completion_tokens
                && observation
                    .completion_tokens
                    .is_none_or(|current| value > current)
            {
                observation.completion_tokens = Some(value);
                changed = true;
            }
            if let Some(value) = latest_context_tokens
                && observation
                    .latest_context_tokens
                    .is_none_or(|current| value > current)
            {
                observation.latest_context_tokens = Some(value);
                changed = true;
            }
            if changed {
                observation.observation_sequence =
                    observation.observation_sequence.saturating_add(1);
                progress.version = progress.version.saturating_add(1);
            }
            changed
        });
    }

    /// Publishes the elapsed response time measured by the invocation's monotonic timer.
    ///
    /// Monotonic within one observation generation; [`Self::begin_recovery`] restarts it for the
    /// retried attempt, so a long abandoned attempt cannot block the new one's timing.
    pub fn observe_response_millis(&self, response_millis: u64) {
        self.sender.send_if_modified(|progress| {
            if progress.usage_closed {
                return false;
            }
            let Some(observation) = progress.usage.as_mut() else {
                return false;
            };
            if observation
                .response_millis
                .is_some_and(|current| response_millis <= current)
            {
                return false;
            }
            observation.response_millis = Some(response_millis);
            observation.observation_sequence = observation.observation_sequence.saturating_add(1);
            progress.version = progress.version.saturating_add(1);
            true
        });
    }

    /// Withdraws the current generation's live usage and response time as one group.
    ///
    /// Failing, cancelled and exhausted attempts call this before any snapshot carrying their
    /// terminal clock is published, so a consumer sees an unusable pair (and falls back to the
    /// canonical sample) instead of pre-failure tokens paired with the failure timestamp. Content,
    /// failed observations and the terminal receipt are untouched, and the withdrawal lasts until
    /// [`Self::begin_recovery`] starts the next generation.
    pub fn close_live_usage(&self) {
        self.sender.send_if_modified(|progress| {
            if progress.usage_closed {
                return false;
            }
            progress.usage_closed = true;
            if progress.usage.is_none() {
                return false;
            }
            progress.clear_live_measurement();
            progress.version = progress.version.saturating_add(1);
            true
        });
    }

    /// Applies one in-place edit to the newest observation snapshot, notifying observers once.
    ///
    /// The producer owns the only live snapshot, so this edits the stored part list in place while
    /// the watch still holds its only reference. The moment a consumer has cloned a snapshot the
    /// list is shared, so the edit reproduces only the chunk it changes with copy-on-write — plus the
    /// small chunk index when it changes an already-filled chunk — and the cloned snapshot keeps
    /// exactly the parts it saw. This removes the per-event copy of the *whole* list, not all
    /// copying: a consumer that keeps a clone of every frame can still force a copy of the chunk its
    /// frame shares, and nothing here promises a measured performance.
    ///
    /// # Contract
    /// `edit` runs on the caller's task **inside the watch's write lock**, so it must not borrow the
    /// same watch again: calling [`Self::publish`], [`Self::latest`], [`Self::edit_parts`] or
    /// anything else that reads or writes this watch from within the closure re-enters the lock and
    /// deadlocks. It must stay synchronous and bounded — no blocking, no I/O, no waiting on another
    /// task. Whatever the closure writes to the list is exactly what observers see.
    ///
    /// The snapshot version advances by one and observers are notified once for *every* call,
    /// including a call whose closure refuses the change (for example a charge that rejects the next
    /// bytes): the accepted content is whatever the closure left in place, but the version and the
    /// notification are not tied to an accepted change.
    pub fn edit_parts<R>(&self, edit: impl FnOnce(&mut ModelParts) -> R) -> R {
        let mut result = None;
        self.sender.send_modify(|progress| {
            progress.version = progress.version.saturating_add(1);
            result = Some(edit(&mut progress.parts));
        });
        result.expect("the edit runs exactly once")
    }

    /// Captures the last published preview for a terminal failure receipt.
    pub fn latest(&self) -> ModelProgress {
        self.sender.borrow().clone()
    }
}

/// Current request identity supplied by the framework with its last observed preview.
#[derive(Debug, Clone)]
pub struct ActiveModelProgress {
    pub attempt_id: String,
    pub progress: ModelProgress,
}

/// Why a model call could not be resolved against this request's declarations.
/// Names here are diagnostic wire names, never executable stable tool identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ModelToolCallRejection {
    #[error("unknown tool name {name:?}")]
    UnknownTool { name: String },
    #[error("invalid arguments for tool {name:?}: {reason}")]
    InvalidArguments { name: String, reason: String },
}

/// A local call candidate normalized by the model implementation.
/// Rejected candidates retain raw wire arguments and must never execute. An unknown name has no
/// stable tool identity; a known tool whose argument conversion failed retains its stable identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelToolCall {
    /// Unambiguous attempt-scoped internal identity. The model adapter retains the original
    /// provider ID and replay mapping in its opaque data; core does not decode this namespace.
    pub call_id: String,
    pub tool_id: String,
    pub arguments: OpaquePayload,
    /// Taken from this request's frozen declaration, never from a refreshed registry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_contract: Option<ToolPresentationContract>,
    /// Absent in successful calls and old history; absence does not imply a historical rejection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<ModelToolCallRejection>,
}

/// What a response without tool calls asks the owning Turn to do next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelTurnAction {
    Continue,
    /// Also the implicit action recorded by outputs predating this field.
    #[default]
    Finish,
}

/// A proposed step. The Thread commits its content and private context together.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStepOutput {
    /// Tool calls retain their own dispatch and control semantics.
    #[serde(default)]
    pub turn_action: ModelTurnAction,
    pub attempt_id: String,
    pub base_context_revision: u64,
    pub content: Vec<ContextContent>,
    pub tool_calls: Vec<ModelToolCall>,
    pub private_context: Option<OpaquePayload>,
    pub usage: ModelUsage,
}

/// Service-reported counters. Cache values are subsets of total input, not additional input.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    /// Provider-reported total, retained even when one side is not reported separately.
    #[serde(default)]
    pub total_tokens: Option<u64>,
}

/// Portable failure classes. Provider-specific details are retained as the error source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelFailureKind {
    LocalOutputLimit,
    LocalCapacity,
    Cancelled,
    UnsupportedContent,
    IncompatibleContext,
    ContextLimit,
    OutputLimit,
    Unavailable,
    InvalidResponse,
    ImplementationPanicked,
}

/// Durable model-owned facts, also retained when failure precedes ordinary attempt admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFailureFacts {
    pub kind: ModelFailureKind,
    pub details: Option<Box<OpaquePayload>>,
    pub usage: Box<ModelUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<ModelRepairFailure>,
}

/// Failure of the attempted context repair, independent of the original model failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ModelRepairFailure {
    InvalidContext,
    Execution { description: String },
    Storage { description: String },
    Preparation { description: String },
}

impl std::fmt::Display for ModelRepairFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidContext => {
                formatter.write_str("context compaction did not produce a shorter replacement")
            }
            Self::Execution { description }
            | Self::Storage { description }
            | Self::Preparation { description } => formatter.write_str(description),
        }
    }
}

/// Invocation failure with usage observed before termination.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelError {
    /// Runtime-only, single-use permission. History still records the failure facts alone.
    #[serde(skip)]
    pub context_recovery: Option<Box<ModelContextRecovery>>,
    /// Producer-owned facts observed on failure, including optional accounting or protocol material.
    #[serde(default)]
    pub details: Option<Box<OpaquePayload>>,
    pub kind: ModelFailureKind,
    /// Kept out of the inline error value so propagating failures stays cheap as usage grows.
    pub usage: Box<ModelUsage>,
    /// Formats without an explicit null (TOML state checkpoints) omit an absent source, so the
    /// field must default instead of requiring it during decode.
    #[serde(default)]
    #[serde(with = "crate::__error_record::optional")]
    pub source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

/// Retry consumption carried across transport changes and context compaction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModelRecoveryRetryState {
    /// Shared retry ordinal for the resumed attempt, never reset by compaction.
    pub retry: u32,
    /// A response-wait timeout already consumed its one retry.
    pub response_timeout_retried: bool,
    /// An accepted/uncertain ordinary generation already consumed its one replay.
    pub uncertain_replay_used: bool,
}

/// Runtime-issued, single-use permission to resume a context-limited logical request.
#[derive(Debug, Clone)]
pub struct ModelContextRecovery {
    thread_id: String,
    turn_id: String,
    attempt_id: String,
    retry_state: ModelRecoveryRetryState,
    input_bytes: usize,
    binding: u64,
    earliest_send: Option<std::time::Instant>,
    consumed: Arc<AtomicBool>,
}

impl ModelContextRecovery {
    pub fn is_consumed(&self) -> bool {
        self.consumed.load(Ordering::Acquire)
    }
    pub fn new(
        thread_id: String,
        turn_id: String,
        attempt_id: String,
        retry_state: ModelRecoveryRetryState,
        input_bytes: usize,
        binding: u64,
        earliest_send: Option<std::time::Instant>,
    ) -> Self {
        Self {
            thread_id,
            turn_id,
            attempt_id,
            retry_state,
            input_bytes,
            binding,
            earliest_send,
            consumed: Arc::default(),
        }
    }

    pub fn belongs_to(&self, thread: &str, turn: &str, attempt: &str) -> bool {
        self.thread_id == thread
            && self.turn_id == turn
            && self.attempt_id == attempt
            && !self.consumed.load(Ordering::Acquire)
    }

    /// Resumes this logical request with shorter model input. Subsequent uses are refused.
    pub fn consume(
        &self,
        thread: &str,
        turn: &str,
        input_bytes: usize,
        binding: u64,
    ) -> Option<(&str, ModelRecoveryRetryState, Option<std::time::Instant>)> {
        if self.thread_id != thread
            || self.turn_id != turn
            || self.binding != binding
            || self.retry_state.retry == 0
            || input_bytes >= self.input_bytes
            || self.consumed.swap(true, Ordering::AcqRel)
        {
            return None;
        }
        Some((&self.attempt_id, self.retry_state, self.earliest_send))
    }
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "model call failed: {:?}", self.kind)?;
        if let Some(source) = &self.source {
            write!(formatter, ": {source}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ModelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_deref().map(|error| error as _)
    }
}

impl ModelError {
    /// Captures producer facts without retaining runtime error objects or interpreting their payload.
    pub fn failure_facts(&self) -> ModelFailureFacts {
        ModelFailureFacts {
            kind: self.kind,
            details: self.details.clone(),
            usage: self.usage.clone(),
            repair: None,
        }
    }

    fn from_panic(source: crate::__error_record::BoundaryPanic) -> Self {
        Self {
            context_recovery: None,
            kind: ModelFailureKind::ImplementationPanicked,
            details: None,
            usage: Box::default(),
            source: Some(Box::new(source)),
        }
    }
}

/// Accuracy declared by the model adapter's token estimator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EstimateAccuracy {
    Exact,
    Approximate,
    /// Observed usage with unmeasurable additions; cannot prove that input fits.
    LowerBound,
}

/// Model-supplied input token estimate. Absence remains unknown, not zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenEstimate {
    pub tokens: u64,
    pub accuracy: EstimateAccuracy,
}

#[derive(Default)]
struct SessionHealth {
    poisoned: AtomicBool,
    closing: AtomicBool,
}
impl SessionHealth {
    fn ensure_available(&self) -> Result<(), ModelError> {
        if self.poisoned.load(Ordering::Acquire) || self.closing.load(Ordering::Acquire) {
            Err(ModelError {
                context_recovery: None,
                details: None,
                kind: ModelFailureKind::Unavailable,
                usage: Box::default(),
                source: Some(Box::new(std::io::Error::other(
                    "model session requires replacement or is closing",
                ))),
            })
        } else {
            Ok(())
        }
    }
}

/// Provider-independent model facts frozen at request admission for cumulative usage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageBinding {
    /// Opaque route identity supplied by the model implementation; absent origins stay unknown.
    #[serde(default)]
    pub route_identity: Option<String>,
    pub model: String,
    /// Context window this request may actually use; `None` stays unknown.
    pub context_window: Option<u64>,
    /// Capacity the bound model itself declares; never inferred from the effective window.
    #[serde(default)]
    pub max_context_window: Option<u64>,
    /// Finally resolved automatic compaction threshold of the bound route; `None` stays unknown.
    ///
    /// It already accounts for the model default, the user override and the safety ceiling, so
    /// consumers never recompute it from current settings. Auxiliary calls without the owning
    /// Thread's compaction policy leave it unknown.
    #[serde(default)]
    pub auto_compact_limit: Option<u64>,
}

/// One-shot invocation bound to the implementation that prepared its request.
///
/// Preparation cannot start unowned model work. Executing consumes this handle; a second
/// dispatch requires a separately identified attempt. Dropping an unstarted call drops its future.
pub struct PreparedModelCall {
    request_metadata: Option<OpaquePayload>,
    usage_binding: Option<ModelUsageBinding>,
    tool_projection: Option<OpaquePayload>,
    session_health: Option<Arc<SessionHealth>>,
    input_estimate: Option<TokenEstimate>,
    draft: Option<ModelDraft>,
    future: BoxFuture<'static, ModelCallExit>,
}

impl PreparedModelCall {
    /// Wraps a prepared, cancellation-aware operation without polling it.
    pub fn new(
        future: impl Future<Output = Result<ModelStepOutput, ModelError>> + Send + 'static,
    ) -> Self {
        Self::new_with_current(async move {
            ModelCallExit {
                result: future.await,
                current: None,
            }
        })
    }

    /// Wraps the existing execution exit with its final producer-owned current snapshot.
    /// The producer must construct this before dropping its accumulator, on every exit path.
    pub fn new_with_current(future: impl Future<Output = ModelCallExit> + Send + 'static) -> Self {
        Self {
            future: Box::pin(future),
            usage_binding: None,
            input_estimate: None,
            session_health: None,
            tool_projection: None,
            request_metadata: None,
            draft: None,
        }
    }

    /// Installs the single revocable capture endpoint serviced by this invocation's producer.
    pub fn with_draft(mut self, capture: ModelDraft) -> Self {
        self.draft = Some(capture);
        self
    }

    pub fn draft(&self) -> Option<&ModelDraft> {
        self.draft.as_ref()
    }

    /// Freezes adapter-owned request provenance without exposing provider types to core.
    pub fn with_request_metadata(mut self, metadata: OpaquePayload) -> Self {
        self.request_metadata = Some(metadata);
        self
    }

    /// Returns the metadata of this exact prepared request.
    pub fn request_metadata(&self) -> Option<&OpaquePayload> {
        self.request_metadata.as_ref()
    }

    /// Freezes portable model identity and capacity for storage-independent usage accounting.
    pub fn with_usage_binding(mut self, binding: ModelUsageBinding) -> Self {
        self.usage_binding = Some(binding);
        self
    }

    /// Returns the binding selected for this prepared invocation.
    pub fn usage_binding(&self) -> Option<&ModelUsageBinding> {
        self.usage_binding.as_ref()
    }

    /// Freezes model-owned materials for tools produced by this invocation. Core does not decode them.
    pub fn with_tool_projection(mut self, projection: OpaquePayload) -> Self {
        self.tool_projection = Some(projection);
        self
    }

    /// Returns the exact tool projection materials associated with this prepared adapter.
    pub fn tool_projection(&self) -> Option<&OpaquePayload> {
        self.tool_projection.as_ref()
    }

    /// Attaches the estimate for this exact prepared input, not a separately reconstructed request.
    pub fn with_input_estimate(mut self, estimate: TokenEstimate) -> Self {
        self.input_estimate = Some(estimate);
        self
    }

    /// Returns the adapter's estimate and declared precision for the frozen input.
    pub fn input_estimate(&self) -> Option<TokenEstimate> {
        self.input_estimate
    }

    /// Dispatches this attempt exactly once.
    ///
    /// # Errors
    /// Returns the implementation failure with any observed usage.
    pub async fn execute(self) -> Result<ModelStepOutput, ModelError> {
        self.execute_with_current().await.result
    }

    /// Executes once, handing final observations to the owner through the ordinary exit path.
    pub async fn execute_with_current(self) -> ModelCallExit {
        if let Some(health) = &self.session_health
            && let Err(error) = health.ensure_available()
        {
            return ModelCallExit {
                result: Err(error),
                current: None,
            };
        }
        match crate::__error_record::catch_boundary("model execution", self.future).await {
            Ok(result) => result,
            Err(source) => {
                if let Some(health) = self.session_health {
                    health.poisoned.store(true, Ordering::Release);
                }
                ModelCallExit {
                    result: Err(ModelError::from_panic(source)),
                    current: None,
                }
            }
        }
    }
}

impl fmt::Debug for PreparedModelCall {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedModelCall")
            .finish_non_exhaustive()
    }
}

trait ErasedModelSession: Send {
    fn prepare(
        &mut self,
        request: ModelRequest,
    ) -> BoxFuture<'_, Result<PreparedModelCall, ModelError>>;
    fn close(&mut self) -> BoxFuture<'_, Result<(), ModelError>>;
}

impl<T: ModelSession> ErasedModelSession for T {
    fn prepare(
        &mut self,
        request: ModelRequest,
    ) -> BoxFuture<'_, Result<PreparedModelCall, ModelError>> {
        Box::pin(ModelSession::prepare(self, request))
    }

    fn close(&mut self) -> BoxFuture<'_, Result<(), ModelError>> {
        Box::pin(ModelSession::close(self))
    }
}

/// Owned erasure for one serial model session, deliberately not Clone or Sync.
pub struct DynModelSession {
    health: Arc<SessionHealth>,
    inner: Box<dyn ErasedModelSession>,
}

impl DynModelSession {
    /// Takes ownership of a Thread-local implementation.
    pub fn new(session: impl ModelSession) -> Self {
        Self {
            inner: Box::new(session),
            health: Arc::new(SessionHealth::default()),
        }
    }

    pub fn is_available(&self) -> bool {
        self.health.ensure_available().is_ok()
    }

    /// Prepares the next immutable attempt.
    ///
    /// # Errors
    /// Returns invalid input, incompatible context, or preparation failure.
    pub async fn prepare(
        &mut self,
        request: ModelRequest,
    ) -> Result<PreparedModelCall, ModelError> {
        self.health.ensure_available()?;
        match crate::__error_record::catch_boundary("model preparation", async {
            self.inner.prepare(request).await
        })
        .await
        {
            Ok(result) => {
                let mut call = result?;
                call.session_health = Some(self.health.clone());
                Ok(call)
            }
            Err(source) => {
                self.health.poisoned.store(true, Ordering::Release);
                Err(ModelError::from_panic(source))
            }
        }
    }

    /// Closes resources before the Thread releases its model session.
    ///
    /// # Errors
    /// A failed close retains this owner so the caller can retry.
    pub async fn close(&mut self) -> Result<(), ModelError> {
        self.health.closing.store(true, Ordering::Release);
        crate::__error_record::catch_boundary("model close", async { self.inner.close().await })
            .await
            .map_err(ModelError::from_panic)?
    }
}

impl fmt::Debug for DynModelSession {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DynModelSession")
            .finish_non_exhaustive()
    }
}

/// Provenance for a historical capacity observation; it is never a substitute for accounting.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageOrigin {
    /// Exact successful assistant record. Later tool deliveries were not part of this response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_record_id: Option<String>,
    pub binding: crate::model::ModelUsageBinding,
    pub input_revision: u64,
    pub context_revision: u64,
    #[serde(default)]
    pub input_record_count: usize,
    #[serde(default)]
    pub input_hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PreviousContextUsage {
    pub usage: crate::model::ModelUsage,
    pub origin: ModelUsageOrigin,
}

impl PreviousContextUsage {
    /// Checks the retained input prefix and final tool plan after host visibility changes.
    /// The model implementation must separately verify `origin.binding.route_identity`.
    pub fn matches_input(&self, request: &ModelRequest) -> bool {
        let Some(expected) = &self.origin.input_hash else {
            return false;
        };
        let records = &request.context.records;
        let count = self.origin.input_record_count;
        if count > records.len()
            || records
                .iter()
                .rev()
                .take(records.len() - count)
                .any(|record| {
                    matches!(
                        record.source,
                        ContextSource::Instruction | ContextSource::InstructionSnapshot { .. }
                    )
                })
        {
            return false;
        }
        input_prefix_hash(
            records,
            count,
            &request.tools,
            request.tool_call_mode,
            &request.solo_tool_ids,
        )
        .is_ok_and(|actual| actual == *expected)
    }
}

/// Immutable input prefix and tool plan identity; no producer contents enter diagnostics.
pub fn model_input_hash(
    records: &ContextRecords,
    tools: &[ModelToolDeclaration],
    mode: crate::model::ToolCallMode,
    solo: &[String],
) -> Result<String, serde_json::Error> {
    input_prefix_hash(records, records.len(), tools, mode, solo)
}

fn input_prefix_hash(
    records: &ContextRecords,
    count: usize,
    tools: &[ModelToolDeclaration],
    mode: crate::model::ToolCallMode,
    solo: &[String],
) -> Result<String, serde_json::Error> {
    use sha2::Digest;
    use std::io::{self, Write};

    #[derive(Default)]
    struct HashWriter(sha2::Sha256);
    impl Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mode = match mode {
        crate::model::ToolCallMode::Sequential => "sequential",
        crate::model::ToolCallMode::Parallel => "parallel",
    };
    // Resume the original JSON tuple [[record,...],tools,mode,solo] at an immutable
    // record boundary. Tool selection and visibility are always checked afresh.
    let (start, prefix) = records.input_checkpoint(count).unwrap_or_else(|| {
        let mut prefix = sha2::Sha256::new();
        prefix.update(b"[[");
        (0, prefix)
    });
    let mut sink = io::BufWriter::new(HashWriter(prefix));
    for index in start..count {
        if index != 0 {
            sink.write_all(b",").map_err(serde_json::Error::io)?;
        }
        serde_json::to_writer(&mut sink, &records[index])?;
    }
    if count == records.len() {
        sink.flush().map_err(serde_json::Error::io)?;
        records.remember_input(&sink.get_ref().0);
    }
    sink.write_all(b"],").map_err(serde_json::Error::io)?;
    serde_json::to_writer(&mut sink, tools)?;
    sink.write_all(b",").map_err(serde_json::Error::io)?;
    serde_json::to_writer(&mut sink, mode)?;
    sink.write_all(b",").map_err(serde_json::Error::io)?;
    serde_json::to_writer(&mut sink, solo)?;
    sink.write_all(b"]").map_err(serde_json::Error::io)?;
    let hash = sink
        .into_inner()
        .map_err(|error| serde_json::Error::io(error.into_error()))?;
    Ok(crate::context::finish_content_hash(hash.0))
}

#[cfg(test)]
mod input_hash_tests {
    use super::*;
    use crate::context::ContextRecord;
    use crate::model::ToolCallMode;

    #[test]
    fn streamed_hash_matches_persisted_json_for_empty_partial_and_full_prefixes() {
        let make_record = |id: &str| ContextRecord {
            id: id.into(),
            turn_id: None,
            source: ContextSource::User,
            content: vec![ContextContent::Text {
                text: "中文\n".repeat(2048).into(),
            }],
            tool_data: Default::default(),
            tool_calls: Vec::new(),
        };
        let input = vec![make_record("first"), make_record("second")];
        let records: ContextRecords = input.clone().into();
        let solo = vec![String::from("solo")];
        let tools: &[ModelToolDeclaration] = &[];
        let mut fork = records.clone();
        model_input_hash(&fork, tools, ToolCallMode::Parallel, &solo).unwrap();
        fork.push(make_record("third"));
        for count in [2, 3] {
            let expected =
                serde_json::to_vec(&(&fork.to_vec()[..count], tools, "parallel", &solo)).unwrap();
            assert_eq!(
                input_prefix_hash(&fork, count, tools, ToolCallMode::Parallel, &solo).unwrap(),
                crate::context::content_hash(&expected)
            );
        }
        fork.insert(1, make_record("inserted"));
        let expected = serde_json::to_vec(&(fork.to_vec(), tools, "parallel", &solo)).unwrap();
        assert_eq!(
            model_input_hash(&fork, tools, ToolCallMode::Parallel, &solo).unwrap(),
            crate::context::content_hash(&expected)
        );
        for count in 0..=input.len() {
            let bytes = serde_json::to_vec(&(&input[..count], tools, "parallel", &solo)).unwrap();
            assert_eq!(
                input_prefix_hash(&records, count, tools, ToolCallMode::Parallel, &solo).unwrap(),
                crate::context::content_hash(&bytes)
            );
        }
    }
}
