//! Public Thread state, input contracts and typed outcomes.
use super::*;

/// Upper bound on how many terminal input identities stay resident for same-incarnation
/// idempotency. Older identities are unknown to live admission, which never queries History to
/// recover them. Saving Current preserves at most this same bounded window.
pub(super) const TERMINAL_INPUT_LEDGER_CAPACITY: usize = 64;

/// Upper bound on how many consumed message identities stay resident for same-incarnation
/// idempotency. History keeps the accepted message; this ledger only answers a repeated delivery
/// of a stable message identity, so it is a fixed window and never grows with history.
pub(super) const CONSUMED_MESSAGE_LEDGER_CAPACITY: usize = 64;

/// Upper bound on how many terminal task identities stay resident. History keeps the authoritative
/// task lifecycle; this ledger only answers an already-finished cancellation and read-only
/// inspection with the durable task identity, so it is a fixed window and never grows with history.
const TERMINAL_TASK_LEDGER_CAPACITY: usize = 64;

/// One committed effect batch as retained by the live window.
#[derive(Default)]
struct EffectWindowState {
    exports: std::collections::VecDeque<Arc<HistoryExport>>,
    /// Highest `sequence` already handed off to durable history. Every commit at or below it has
    /// been released, so a consumer behind it resynchronizes from the durable store instead of
    /// reading the exact live batch.
    durable_through: u64,
}

/// Fixed estimate of the non-body structure one admitted record adds to a shared inbox version.
///
/// Measured with a standalone heap probe of `InboxRecords` (same `imbl` 7.0.2 nodes and a
/// `ThreadMessage` layout whose `size_of::<InboxRecord>()` is 128): one `insert_shared` on a
/// version an older export still holds clones the 72-byte `InboxStorage` shell (96 B with its Arc
/// header), one `Arc<InboxRecord>` allocation (144 B: 16 B header plus the inline record) and the
/// path-copied `imbl::HashMap` and `imbl::OrdMap` chains. Counting allocator totals per insert:
/// 1,596 B at a 16-record backlog, 2,424 B at 256, 3,050 B at 1,024 and 4,150 B at 16,384. The
/// fixed value covers that envelope plus the record allocation; it is an admission estimate, not
/// an allocator or RSS bound. The record's own string and context buffers are body bytes already
/// counted by the encoded effect delta.
const INBOX_INSERT_STRUCTURE_BYTES: u64 = 4_608;

/// Fixed estimate of the non-body structure one consumed record removed from the prefix adds to
/// the next inbox version: one `remove_through` clones the same storage shell and path-copies
/// both indexes. Measured per removal: 1,526 B at a 16-record backlog, 2,465 B at 256, 3,334 B at
/// 1,024 and 4,473 B at 16,384. Two index nodes per record are therefore the whole rule; the
/// removed record's body belonged to an earlier commit's delta and is never charged again.
const INBOX_REMOVE_STRUCTURE_BYTES: u64 = 5_120;

/// One immutable export from a Current owner to its independent history consumer.
/// The state is the original observation cut needed by the product projector. It is never a
/// recovery document, a history fence, or a candidate for saving Current.
#[derive(Debug, Clone)]
pub struct HistoryExport {
    pub effect: Arc<ThreadEffectBatch>,
    pub state: ThreadSnapshot,
    /// Transient reliable-output reservation transferred with this exact export.
    pub output_claim: Option<String>,
    measured: std::sync::OnceLock<(std::sync::Weak<ThreadEffectBatch>, Option<u64>)>,
    /// Non-body inbox structure estimate for the same effect identity as `measured`, so enqueue
    /// and release of this export read one cached value instead of measuring twice.
    inbox_structure: std::sync::OnceLock<(std::sync::Weak<ThreadEffectBatch>, u64)>,
}

impl HistoryExport {
    pub fn new(
        effect: Arc<ThreadEffectBatch>,
        state: ThreadSnapshot,
        output_claim: Option<String>,
    ) -> Self {
        Self {
            effect,
            state,
            output_claim,
            measured: std::sync::OnceLock::new(),
            inbox_structure: std::sync::OnceLock::new(),
        }
    }

    /// Charge the commit shell and owned maps as well as the encoded delta. The persistent
    /// context and identity indexes share their prefix, so do not charge the whole transcript
    /// again. This is an admission estimate, not an allocator measurement.
    pub fn retained_bytes(&self) -> Option<u64> {
        fn entries<T>(map: &std::collections::BTreeMap<String, T>) -> u64 {
            (map.len() as u64).saturating_mul(std::mem::size_of::<(String, T)>() as u64)
        }
        let state = &self.state;
        Some(
            self.encoded_effect_bytes()?
                .saturating_add(std::mem::size_of::<Self>() as u64)
                .saturating_add(entries(&state.tasks))
                .saturating_add(entries(&state.permissions))
                .saturating_add(entries(&state.extensions))
                .saturating_add(entries(&state.interactions))
                .saturating_add(entries(&state.tool_progress))
                .saturating_add(self.inbox_structure_bytes()),
        )
    }

    /// Non-body structure this commit's inbox change leaves in the shared version: one index path
    /// copy per admitted record and per consumed prefix record. The delta's body bytes are already
    /// inside [`Self::encoded_effect_bytes`], so the resident inbox or its context is never charged
    /// again, and a shared prefix costs nothing more for later exports.
    fn inbox_structure_bytes(&self) -> u64 {
        let measure = || {
            let inserted = self.effect.inbox.len() as u64;
            // The export snapshot keeps the pre-prune inbox: records at or below the watermark are
            // exactly the consumed prefix the live state drops right after this export is made.
            let removed = self
                .state
                .inbox
                .iter_through(self.state.consumed_messages)
                .count() as u64;
            inserted
                .saturating_mul(INBOX_INSERT_STRUCTURE_BYTES)
                .saturating_add(removed.saturating_mul(INBOX_REMOVE_STRUCTURE_BYTES))
        };
        let (effect, bytes) = self
            .inbox_structure
            .get_or_init(|| (Arc::downgrade(&self.effect), measure()));
        if std::ptr::eq(effect.as_ptr(), Arc::as_ptr(&self.effect)) {
            *bytes
        } else {
            measure()
        }
    }

    /// Compact JSON length shared by output reservations, pressure and admission retries.
    /// A detached clone may replace the effect via Arc::make_mut. The weak identity keeps
    /// that clone from reusing the old length without retaining the old effect content.
    pub fn encoded_effect_bytes(&self) -> Option<u64> {
        let measure = || crate::thread::journal::encoded_json_bytes(self.effect.as_ref()).ok();
        let (effect, bytes) = self
            .measured
            .get_or_init(|| (Arc::downgrade(&self.effect), measure()));
        if std::ptr::eq(effect.as_ptr(), Arc::as_ptr(&self.effect)) {
            *bytes
        } else {
            measure()
        }
    }
}

/// Shared transient live effect window for committed execution facts.
///
/// The owner and its handles read the newest committed interaction, permission or tool delivery
/// from this window instead of keeping a checkpoint-visible payload ledger. It is the same buffer
/// live observers consume and is never serialized into checkpoints. Once an entry is released,
/// only an explicit historical query may read its archive; live commands do not recover it.
///
/// # Bound and release semantics
/// With a history sink, the window is bounded by storage pressure. A fixed handoff watermark
/// releases covered batches immediately. A consumer can recover them from its history sink.
/// A memory-only owner instead evicts older batches by size and count, and readers see a gap.
///
/// The window therefore performs no serialization and no byte accounting of its own: a commit only
/// clones an `Arc` into the deque, so publishing never blocks on encoding a full body.
pub(crate) struct EffectWindow {
    state: std::sync::RwLock<EffectWindowState>,
}

impl Default for EffectWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for EffectWindow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never block a diagnostic print behind an in-progress commit, mirroring `RwLock`'s own
        // `Debug` contract.
        match self.state.try_read() {
            Ok(state) => formatter
                .debug_struct("EffectWindow")
                .field("batches", &state.exports.len())
                .field("durable_through", &state.durable_through)
                .finish(),
            Err(_) => formatter.write_str("EffectWindow { <locked> }"),
        }
    }
}

impl EffectWindow {
    pub(crate) fn new() -> Self {
        Self {
            state: std::sync::RwLock::new(EffectWindowState::default()),
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, EffectWindowState> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, EffectWindowState> {
        self.state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn push_current(&self, export: Arc<HistoryExport>) {
        self.write().exports.push_back(export);
    }

    pub(super) fn current_page(
        &self,
        after: u64,
        limit: usize,
    ) -> Result<Vec<Arc<HistoryExport>>, ThreadError> {
        let state = self.read();
        if after > state.published_through()
            || state
                .frontier()
                .is_some_and(|frontier| after.saturating_add(1) < frontier)
        {
            return Err(ThreadError::InvalidContext);
        }
        Ok(state.after(after).take(limit).cloned().collect())
    }

    /// Releases every batch covered by a confirmed durable watermark.
    ///
    /// The handoff is the moment the facts become answerable from the durable store, so the live
    /// bodies are dropped immediately rather than cached as a second history (`design/15` §15.1).
    /// A consumer that has not consumed them yet observes an explicit gap and resynchronizes from
    /// history instead of reading a stale body or losing the fact.
    pub(super) fn release_through(&self, durable_sequence: u64) {
        self.write().release_through(durable_sequence, drop);
    }

    pub(super) fn acknowledge_durable_through(&self, through: u64) {
        let mut outputs = Vec::new();
        self.write().release_through(through, |export| {
            if export
                .effect
                .deliveries
                .iter()
                .any(|delivery| delivery.output.has_process_output_handoff())
            {
                outputs.push(export);
            }
        });
        for export in outputs {
            export.effect.acknowledge_durable_process_outputs();
        }
    }

    /// Export publication precedes the coalescing Current snapshot. Validate
    /// and release under the window's own lock so handoff never depends on it.
    pub(super) fn release_export_through(&self, through: u64) -> Result<(), ThreadError> {
        let mut state = self.write();
        if through > state.published_through() {
            return Err(ThreadError::InvalidContext);
        }
        state.release_through(through, drop);
        Ok(())
    }

    /// First commit sequence the window can still serve, or `None` while it can serve everything.
    ///
    /// After a durable handoff the released commits are no longer resident, so the frontier moves
    /// past them: a consumer behind it resynchronizes from durable history.
    pub(super) fn start(&self) -> Option<u64> {
        self.read().frontier()
    }

    /// One atomic page read: either the retained batches strictly after `after`, or an explicit gap.
    ///
    /// The gap check and the copy happen under one lock, so a concurrent durable release can never
    /// turn "no gap" into a silently empty page. The copy is bounded by `limit`, so reading a page
    /// never duplicates a whole window.
    pub(super) fn page_through(&self, after: u64, through: u64, limit: usize) -> WindowPage {
        let state = self.read();
        if let Some(next_available) = state
            .frontier()
            .filter(|frontier| after.saturating_add(1) < *frontier)
        {
            return WindowPage::Gap { next_available };
        }
        WindowPage::Page(
            state
                .after(after)
                .take_while(|export| export.effect.sequence <= through)
                .take(limit)
                .map(|export| Arc::clone(&export.effect))
                .collect(),
        )
    }

    /// Every retained (not yet durable) batch, oldest first.
    pub(super) fn retained(&self) -> Vec<Arc<ThreadEffectBatch>> {
        self.read()
            .exports
            .iter()
            .map(|export| Arc::clone(&export.effect))
            .collect()
    }
}

/// One atomic read of the transient effect window.
pub(super) enum WindowPage {
    /// Retained batches strictly after the requested sequence, oldest first.
    Page(Vec<Arc<ThreadEffectBatch>>),
    /// The requested sequence is behind the released durable frontier, so the caller must
    /// resynchronize from durable history.
    Gap { next_available: u64 },
}

impl EffectWindowState {
    /// Both readers use the same ordered window. Seek under the window lock so a
    /// concurrent handoff cannot turn a gap into an apparently empty page.
    fn after(&self, sequence: u64) -> impl Iterator<Item = &Arc<HistoryExport>> {
        let start = self
            .exports
            .partition_point(|export| export.effect.sequence <= sequence);
        self.exports.range(start..)
    }

    fn published_through(&self) -> u64 {
        self.exports.back().map_or(self.durable_through, |export| {
            export.effect.sequence.max(self.durable_through)
        })
    }

    fn release_through(&mut self, through: u64, mut released: impl FnMut(Arc<HistoryExport>)) {
        self.durable_through = self.durable_through.max(through);
        let durable = self.durable_through;
        while let Some(export) = self
            .exports
            .pop_front_if(|export| export.effect.sequence <= durable)
        {
            released(export);
        }
    }

    /// First commit sequence the window can still serve, if anything was ever released.
    fn frontier(&self) -> Option<u64> {
        self.exports
            .front()
            .map(|export| export.effect.sequence)
            .or_else(|| (self.durable_through > 0).then(|| self.durable_through.saturating_add(1)))
    }
}

/// Returns the newest committed fact of one kind still inside the bounded [`EffectWindow`].
///
/// Terminal interaction, permission and delivery bodies are committed history: they must not be
/// cached inside the serialized snapshot. An identical repeated command or a read-only task
/// inspection can return the exact committed body while the window retains it. After handoff,
/// this lookup returns no body; normal commands do not fall back to persisted history.
pub(crate) fn recent_effect_fact<T>(
    window: &EffectWindow,
    mut select: impl FnMut(&ThreadEffectBatch) -> Option<T>,
) -> Option<T> {
    let window = window.read();
    window
        .exports
        .iter()
        .rev()
        .find_map(|export| select(&export.effect))
}

/// Explicit phase of the model execution driver for the newest step.
///
/// The owner sets this at the actual call boundaries of one attempt, so a live projection can tell
/// genuine context preparation (which may itself run a compaction model), request construction,
/// provider admission/wait and the running call apart, instead of inferring "preparing" from a
/// missing fact. It is cleared as soon as the step returns, so it never describes a finished step.
///
/// The phases describe *where the driver is in the model call*, not how far the response has
/// streamed: streaming progress is observed separately through the model progress sender. Only
/// [`Self::Running`] means the prepared provider call is executing, so it is the only phase that may
/// be read as "waiting for the model implementation"; every earlier phase is still local
/// preparation or admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelExecutionPhase {
    /// The context-preparation hook is running; it is the only step that may replace or compact the
    /// context, so it is the one phase that may genuinely run a separate preparation model. Running
    /// the hook does not by itself prove that a compaction or preparation model ran.
    PreparingContext,
    /// Context compaction is actively summarizing or trimming context before the model request is
    /// built. Entered when `force_compaction` is active or when the context-preparation hook
    /// explicitly reports that it has started compacting.
    CompactingContext,
    /// Message/steering/tool records and the immutable model request are being assembled.
    BuildingRequest,
    /// The model implementation is preparing the request (freezing, encoding, estimating) before the
    /// provider call exists. No provider output can be pending yet.
    PreparingRequest,
    /// The driver is waiting for capacity and storage admission before it may build or dispatch the
    /// prepared call. Admission is not a provider wait.
    Admitting,
    /// The prepared provider call is executing and may stream output. Until an observation arrives
    /// this is the only phase that means the driver is waiting on the model implementation.
    Running,
}

/// One already-admitted context compaction visible to the current owner.
///
/// The identity is the exact `context-compaction:<thread>:<commit>` value carried by the matching
/// pending operation. This record is ephemeral and only exists while that operation is in flight.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveContextCompaction {
    pub operation_id: String,
    pub turn_id: Option<String>,
    pub attempt_id: Option<String>,
}

/// Current owner state published after each accepted request or model-output commit.
///
/// A snapshot holds only the facts that current logical execution and live observation still
/// need: current context, unfinished execution, queued input, pending interactions, permission
/// ownership, undelivered results and the current runtime facts. Finished attempts/turns,
/// delivered results, replaced context versions, completed interactions and exported effect
/// deltas live in history and are handed out through [`super::ThreadEffectBatch`] instead. A few
/// bounded ledgers keep the minimal identity of facts that an identical repeated command, a
/// finished task's read-only inspection or a retry still has to answer. Finished interaction,
/// permission and tool-result bodies are never kept here: while their commit is still inside the
/// bounded live [`EffectWindow`] a repeat can read the exact body from there. Older bodies require
/// an explicit historical query and are never fetched to decide live admission.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSnapshot {
    /// Live publication order within this owner incarnation, including previews.
    /// Independent of committed effects and never persisted or compared across owners.
    #[serde(skip)]
    pub observation_revision: u64,
    /// The stopping execution has one accepted, not-yet-started successor.
    #[serde(skip)]
    pub execution_followup_pending: bool,
    /// Resource installation state for this live incarnation only.
    #[serde(skip)]
    pub runtime_bundle: super::RuntimeBundleState,
    /// Live executor retirement owned by this Thread; never part of a checkpoint.
    #[serde(skip)]
    pub tool_cleanup: ToolCleanupState,
    #[serde(skip)]
    pub model_progress: Option<crate::model::ActiveModelProgress>,
    /// Explicit phase of the current model execution driver; `None` when no step is between its
    /// first boundary and its completion. Never persisted: it describes live execution only.
    #[serde(skip)]
    pub model_execution: Option<ModelExecutionPhase>,
    /// The original admitted compaction operation, if context preparation is compacting now.
    ///
    /// This is an ephemeral observation of the operation identity already allocated for the
    /// pending `ContextCompactionEvent::Started`; it is never a second identity or persisted state.
    #[serde(skip)]
    pub active_context_compaction: Option<ActiveContextCompaction>,
    /// Ephemeral producer previews for running tasks; never persisted or used as model context.
    ///
    /// One entry per running call, each holding the producer's own opaque output identities and
    /// shared immutable content blocks. Publishing only clones the `Arc`s, so the owner never keeps
    /// a second full copy of an output that is still streaming, and a slow consumer reads the
    /// newest bounded window instead of a replayed delta queue.
    #[serde(skip)]
    pub tool_progress: std::collections::BTreeMap<String, crate::model::ToolProgress>,
    /// Permission state that is still owned by a live task; finished approvals are history.
    #[serde(default)]
    pub permissions: std::collections::BTreeMap<String, permissions::PermissionRecord>,
    /// Commit-export buffer for permission changes; drained by the commit that exports it.
    #[serde(skip)]
    pub permission_changes: Arc<[permissions::PermissionRecord]>,
    #[serde(default)]
    pub wake_messages_through: u64,
    #[serde(skip)]
    pub input_execution: input::InputExecution,
    /// Pending input installation obligations and their original failures in this owner.
    #[serde(skip)]
    pub input_installations: Arc<std::collections::BTreeMap<String, input::InputInstallation>>,
    /// Accepted input and its routing receipt; only pending entries stay resident as the
    /// execution queue, while a bounded tail of terminal identities lives in
    /// [`Self::terminal_inputs`].
    #[serde(default)]
    pub inputs: Arc<[input::InputRecord]>,
    /// Monotonic next input ordinal. Kept across pruning so a terminal identity never releases its
    /// queue position to a later input.
    #[serde(default)]
    pub input_ordinal: u64,
    /// Bounded tail of minimal identities for admitted inputs that already reached a terminal
    /// state.
    ///
    /// Content is not retained: a repeated submission matches the stored digest and is answered
    /// from the receipt, while a conflicting body remains an identity conflict. Only the newest
    /// [`TERMINAL_INPUT_LEDGER_CAPACITY`] entries stay resident so the ledger cannot grow with
    /// history. Older identities are unknown to admission; neither core nor its host fetches a
    /// permanent identity index to recover them.
    #[serde(default)]
    pub terminal_inputs: Arc<[input::InputIdentity]>,
    /// Commit-export buffer for input changes; drained by the commit that exports it.
    #[serde(skip)]
    pub input_changes: Arc<[input::InputChange]>,
    /// Live session availability; replay never constructs physical model resources.
    #[serde(skip)]
    pub model_available: bool,
    /// Tasks that are still running or whose result has not reached model context yet.
    #[serde(default)]
    pub tasks: std::collections::BTreeMap<String, task::TaskRecord>,
    /// Commit-export buffer for task revisions; drained by the commit that exports it.
    #[serde(skip)]
    pub task_changes: Arc<[task::TaskRecord]>,
    pub commit_sequence: u64,
    pub persistence: cold::PersistenceState,
    pub lifecycle: ThreadLifecycle,
    /// Work this Thread still owes after an interruption; `None` when nothing is owed.
    ///
    /// The one-shot token names owed work without repeating its content. Resume consumes it
    /// when its new execution is reserved; the bounded operation cache retains acceptance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<ContinuationPoint>,
    #[serde(default)]
    pub continuation_operations: std::collections::VecDeque<ContinuationOperation>,
    /// Identity and phase of the execution this owner currently owns.
    ///
    /// Allocated once the driver has selected work and before any Turn record or storage wait
    /// exists, so a stop can name exactly that execution instead of guessing from the newest Turn.
    /// The identity is stable for the execution's whole life: entering the actual Turn keeps it and
    /// only changes the phase and the Turn reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<ActiveExecution>,
    /// Monotonic counter of the execution identities this Thread has handed out.
    ///
    /// An execution identity must never be reused, and a preparing execution has no Turn record to
    /// derive one from, so the counter is the only identity source. It outlives the executions
    /// themselves and is restored with the checkpoint, so a caller that still holds an identity can
    /// never address a newer execution.
    #[serde(default)]
    pub execution_sequence: u64,
    pub context: ContextSnapshot,
    /// Attempts of turns that are still unfinished; their identity and order are needed for
    /// retry, correction and usage observation inside the live Turn.
    ///
    /// Each entry is the lightweight resident form: identity, `input_revision`, status and usage.
    /// The complete terminal outcome, the frozen tool plan and the provider metadata are handed off
    /// through the matching [`super::ThreadEffectBatch`] and never retained here.
    pub attempts: Arc<[RequestAttempt]>,
    /// Thread-wide tool call identity to original owning Turn.
    ///
    /// This lightweight identity ledger outlives context compaction and Turn completion. It holds
    /// no arguments or results; reliable history remains the authority for those bodies.
    #[serde(default)]
    pub live_calls: imbl::OrdMap<String, String>,
    /// Thread-wide admitted attempt identity to original owning Turn.
    ///
    /// Entries survive request release, compaction and restart, so an admitted identity cannot be
    /// reused after its request body has left memory.
    #[serde(default)]
    pub attempt_ids: imbl::OrdMap<String, String>,
    /// Newest attempt with measured input usage, retained across unmeasured failures.
    /// Its origin is replaced together with the counters; accounting remains in attempt effects.
    #[serde(default)]
    pub last_attempt_usage: Option<crate::model::ModelUsage>,
    #[serde(default)]
    pub last_attempt_usage_origin: Option<ModelUsageOrigin>,
    pub discovered_tools: Arc<[ModelToolDeclaration]>,
    /// Turns that are still running; a finished Turn is a history fact.
    pub turns: Arc<[TurnRecord]>,
    pub private_context: Option<OpaquePayload>,
    /// Results that have not reached model context yet; delivered results are history.
    pub deliveries: Arc<[ToolDelivery]>,
    /// Commit-export buffer for context replacements; never resident across a published commit.
    #[serde(skip)]
    pub context_replacements: Arc<[ContextReplacement]>,
    /// Commit-export buffer of durable resource supplements for already-committed tool results.
    ///
    /// A failed archive re-saved after its result was committed names the same call identity, so the
    /// reference supplements that one result instead of a second delivery. The batch is consumed by
    /// the commit that publishes it, so it is never resident across a published commit and the
    /// resident snapshot never grows with repairs.
    #[serde(skip)]
    pub delivery_repairs: Arc<[cold::OutputRepair]>,
    /// Transient export buffer for descriptor evidence in the resource supplements.
    #[serde(skip)]
    pub process_capture_repairs: Arc<[cold::ProcessCaptureRepair]>,
    /// Complete current fact set, one entry per stable host source.
    pub runtime_facts: Arc<[RuntimeFact]>,
    /// Current opaque application records; superseded revisions are history.
    pub extensions: std::collections::BTreeMap<String, extensions::ExtensionRecord>,
    pub extension_sequence: u64,
    /// Unconsumed messages, ordered by sequence; consumed entries are pruned and referenced only
    /// by [`Self::consumed_messages`], so the resident queue is bounded by pending notifications.
    ///
    /// The value is a shared version, so cloning a snapshot or publishing a current state only
    /// shares handles. Rewriting stored records during a cold migration goes through
    /// [`inbox::InboxRecords::try_map_records`] at the migration call site, which rebuilds both
    /// indexes once from the mapped order instead of editing the resident version in place.
    pub inbox: inbox::InboxRecords,
    pub consumed_messages: u64,
    /// Highest message sequence this Thread ever admitted; kept across consumption pruning and the
    /// cold checkpoint like [`Self::input_ordinal`].
    ///
    /// The durable message timeline keys on the admission sequence, and [`Self::consumed_messages`]
    /// is a watermark over that same sequence space, so the value must never be re-derived from the
    /// resident queue alone: once consumption drained the queue it is empty, yet the next admitted
    /// message still has to continue the sequence. Restarting it at one would either overwrite an
    /// earlier parent message with the same timeline key or leave the new message unable to wake the
    /// driver, because it no longer sorts after the consumption watermark.
    #[serde(default)]
    pub inbox_sequence: u64,
    /// Bounded tail of minimal identities for messages the owner already consumed.
    ///
    /// The body is not retained: a repeated delivery matches the stored digest and is answered from
    /// this ledger, while the same identity carrying a different body remains an identity conflict.
    /// Only the newest [`CONSUMED_MESSAGE_LEDGER_CAPACITY`] entries stay resident so the ledger
    /// cannot grow with history.
    #[serde(default)]
    pub consumed_message_identities: Arc<[inbox::MessageIdentity]>,
    /// Interactions the host still has to answer; resolved or cancelled ones are history.
    pub interactions: std::collections::BTreeMap<String, interactions::InteractionRecord>,
    /// Revision of the interaction/permission resource slice, owned by this Thread.
    /// Content changes and actual resident pruning are distinct cuts; token-only
    /// observations and persistence acknowledgements never advance it.
    /// Legacy checkpoints begin at zero without inventing historical revisions.
    #[serde(default)]
    pub interaction_collection_revision: u64,
    /// Commit-export buffer for interaction revisions; drained by the commit that exports it.
    #[serde(skip)]
    pub interaction_changes: Arc<[interactions::InteractionRecord]>,
    /// Bounded tail of terminal task identities linked to their committed result.
    ///
    /// A finished task leaves the resident set, but an already-finished cancellation acknowledgement
    /// and read-only inspection must still answer from its durable identity instead of reviving the
    /// task. Only the newest [`TERMINAL_TASK_LEDGER_CAPACITY`] identities stay resident; a task
    /// record carries no business payload, so this ledger is a minimal identity contract.
    #[serde(default)]
    pub terminal_tasks: Arc<[task::TaskRecord]>,
    /// Commit-export buffer for extension changes; drained by the commit that exports it.
    #[serde(skip)]
    pub extension_changes: Arc<[extensions::ExtensionChange]>,
    /// Constant-size cumulative model accounting for this Thread.
    ///
    /// Current execution only keeps unfinished attempts, so the totals cannot be re-aggregated from
    /// resident attempts. This summary is the single cumulative fact: the configured cold store
    /// folds each committed effect exactly once, either synchronously before the checkpoint is
    /// captured or in its durable writer. A live subscription, a reconnect after window eviction
    /// and a cold restore then read one value instead of whatever attempts remain resident.
    #[serde(default)]
    pub usage_summary: UsageSummary,
}

/// One frozen monetary contribution in a [`UsageSummary`].
/// Constant-size, idempotently-updated cumulative model accounting for one Thread.
///
/// Every field is an absolute total, never a delta, and `applied_sequence` records the highest
/// effect sequence already folded, so folding the same effect twice is a no-op instead of a double
/// count.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    /// Highest committed effect sequence already folded into this summary.
    #[serde(default)]
    pub applied_sequence: u64,
    /// Entire latest binding is replaced at admission, even if no response follows.
    pub binding: Option<crate::model::ModelUsageBinding>,
    pub totals: crate::usage::UsageTotals,
    pub cache: crate::usage::UsageCacheSummary,
    pub context: crate::usage::UsageContextSummary,
    pub throughput: crate::usage::UsageThroughputSummary,
    pub diagnostics: crate::usage::UsageDiagnostics,
    pub pricing: UsagePricingSummary,
}

/// Independent exact monetary projections. Values from different dimensions are never added.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePricingSummary {
    /// Old single-dimensional summary bytes; never folded into either dimension.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_unclassified: Option<String>,
    pub standard: UsageCostSummary,
    pub actual: UsageCostSummary,
}

/// Known contributions remain available even when some calls have unknown costs.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCostSummary {
    pub incomplete: bool,
    pub known_calls: u64,
    pub unknown_calls: u64,
    pub zero_calls: u64,
    pub estimated_costs: Vec<pl_model_types::model::Money>,
    pub confirmed_costs: Vec<pl_model_types::model::Money>,
    pub cache_savings: Vec<pl_model_types::model::Money>,
}

impl<'de> serde::Deserialize<'de> for UsagePricingSummary {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Current {
            standard: UsageCostSummary,
            actual: UsageCostSummary,
            #[serde(default)]
            legacy_unclassified: Option<String>,
        }
        if let Ok(current) = serde_json::from_str::<Current>(raw.get()) {
            return Ok(Self {
                standard: current.standard,
                actual: current.actual,
                legacy_unclassified: current.legacy_unclassified,
            });
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Legacy {
            incomplete: bool,
            estimated_costs: Vec<serde_json::Value>,
            estimated_cache_savings: Vec<serde_json::Value>,
        }
        let legacy: Legacy = serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)?;
        let mut summary = Self {
            legacy_unclassified: Some(raw.get().to_owned()),
            ..Self::default()
        };
        if legacy.incomplete
            || !legacy.estimated_costs.is_empty()
            || !legacy.estimated_cache_savings.is_empty()
        {
            summary.standard.incomplete = true;
            summary.actual.incomplete = true;
        }
        Ok(summary)
    }
}

impl ThreadSnapshot {
    /// Reserves both the transfer cut and its resident cut before installing resource changes.
    pub(crate) fn interaction_collection_revision_for(
        &self,
        previous: &Self,
        interactions: &std::collections::BTreeMap<String, interactions::InteractionRecord>,
        permissions: &std::collections::BTreeMap<String, permissions::PermissionRecord>,
    ) -> Result<u64, ThreadError> {
        let changed =
            previous.interactions != *interactions || previous.permissions != *permissions;
        let revision = previous
            .interaction_collection_revision
            .checked_add(u64::from(changed))
            .ok_or(ThreadError::RevisionExhausted)?;
        revision
            .checked_add(u64::from(
                self.prunes_interaction_collection(interactions, permissions),
            ))
            .ok_or(ThreadError::RevisionExhausted)?;
        Ok(revision)
    }

    fn prunes_interaction_collection(
        &self,
        interactions: &std::collections::BTreeMap<String, interactions::InteractionRecord>,
        permissions: &std::collections::BTreeMap<String, permissions::PermissionRecord>,
    ) -> bool {
        interactions
            .values()
            .any(|record| record.state != interactions::InteractionState::Pending)
            || permissions.values().any(|record| {
                !self.tasks.get(&record.task_id).is_some_and(|task| {
                    !task.status.is_terminal() || self.deliveries.iter().any(|delivery| {
                        delivery.call_id == task.call_id
                            && matches!(&delivery.target, ToolDeliveryTarget::Inbox { message_id }
                                    if self
                                        .inbox
                                        .get_by_id(message_id.as_str())
                                        .is_some_and(|message|
                                            message.sequence > self.consumed_messages))
                    })
                })
            })
    }

    /// Clears volatile execution handles and observation buffers that are never persisted.
    ///
    /// This is the part shared by every captured state: the restart DTO additionally drops
    /// terminal facts with [`Self::retain_live_facts`], while the effect-matched transfer state
    /// keeps them so a history writer can project its own effect.
    pub fn clear_ephemeral(&mut self) {
        self.observation_revision = 0;
        self.model_progress = None;
        self.model_execution = None;
        self.active_context_compaction = None;
        self.tool_progress.clear();
        self.model_available = false;
        self.input_execution = Default::default();
        self.persistence = Default::default();
    }

    /// Drops terminal execution facts and already-exported history from this snapshot.
    ///
    /// After this call the snapshot holds only facts that current execution and live observation
    /// still own. The matching [`super::ThreadEffectBatch`] remains the only copy of everything
    /// dropped here, so history and call records are unaffected.
    pub fn retain_live_facts(&mut self) -> Result<(), ThreadError> {
        // Check before clearing any export buffer or pruning any fact: callers retain the complete
        // original state on exhaustion, including the reliable effect facts it has not handed off.
        let revision = self
            .interaction_collection_revision
            .checked_add(u64::from(self.prunes_interaction_collection(
                &self.interactions,
                &self.permissions,
            )))
            .ok_or(ThreadError::RevisionExhausted)?;
        self.interaction_collection_revision = revision;
        // Export buffers are consumed by the commit that publishes them.
        self.permission_changes = Default::default();
        self.input_changes = Default::default();
        self.task_changes = Default::default();
        self.extension_changes = Default::default();
        self.interaction_changes = Default::default();
        self.context_replacements = Default::default();
        self.delivery_repairs = Default::default();
        self.process_capture_repairs = Default::default();

        if let Some(attempt) = self.attempts.last()
            && attempt.status == AttemptStatus::Committed
            && let Some(facts) = &attempt.facts
            && let Some(usage) = attempt.usage().filter(|usage| usage.input_tokens.is_some())
        {
            self.last_attempt_usage = Some(usage.clone());
            self.last_attempt_usage_origin =
                facts.usage_binding.clone().map(|binding| ModelUsageOrigin {
                    binding,
                    input_revision: attempt.input_revision,
                    context_revision: self.context.revision,
                    input_record_count: facts.input_record_count,
                    input_hash: facts.input_hash.clone(),
                });
        }

        retain_arc_slice(&mut self.turns, |turn| turn.state == TurnState::Running);
        let running_turns = self
            .turns
            .iter()
            .map(|turn| turn.turn_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        // A Turn that is still running keeps all of its attempts for retry, correction and
        // duplicate-call rejection. An in-flight attempt is current execution even without a Turn
        // record: like a running task it owns a live producer preview, so it stays resident until
        // its outcome commits and observation can advertise that preview. A Turn whose record
        // already left the resident set keeps only its newest retryable attempt, which is the single
        // bounded seed `retry_attempt` reuses; every other finished attempt is history.
        let retry_seed = self
            .attempts
            .iter()
            .rev()
            .find(|attempt| !running_turns.contains(attempt.turn_id.as_str()))
            .filter(|attempt| {
                matches!(
                    attempt.status,
                    AttemptStatus::Failed | AttemptStatus::Cancelled
                )
            })
            .map(|attempt| attempt.attempt_id.clone());
        retain_arc_slice(&mut self.attempts, |attempt| {
            running_turns.contains(attempt.turn_id.as_str())
                || attempt.status == AttemptStatus::Running
                || retry_seed.as_deref() == Some(attempt.attempt_id.as_str())
        });
        // The complete request facts of an attempt are the effect batch's copy: the commit that
        // exported them already owns them, so the resident attempt keeps only identity,
        // `input_revision`, status and usage.
        clear_attempt_facts(&mut self.attempts);
        // Identities are Thread-wide: compaction and Turn completion must never make a model's
        // previously admitted identity executable again. Only strings live in these ledgers.

        // A resolved or cancelled interaction is committed history: its complete record is already
        // in the matching effect batch inside the bounded live [`EffectWindow`], so the snapshot
        // keeps only the still-pending map instead of a checkpoint-visible payload ledger.
        self.interactions
            .retain(|_, record| record.state == interactions::InteractionState::Pending);

        // Terminal inputs keep their identity contract without retaining their bodies, bounded to
        // the newest window; older identities are answered from the host's durable index.
        let newest_ordinal = self
            .inputs
            .iter()
            .map(|record| record.ordinal)
            .max()
            .unwrap_or(0);
        self.input_ordinal = self.input_ordinal.max(newest_ordinal);
        let mut terminal = self.terminal_inputs.to_vec();
        for record in self.inputs.iter() {
            if record.state == input::InputState::Pending {
                continue;
            }
            if terminal
                .iter()
                .any(|identity| identity.id == record.input.id)
            {
                continue;
            }
            terminal.push(input::InputIdentity::from_record(record));
        }
        retain_arc_slice(&mut self.inputs, |record| {
            record.state == input::InputState::Pending
        });
        let excess = terminal
            .len()
            .saturating_sub(TERMINAL_INPUT_LEDGER_CAPACITY);
        if excess > 0 {
            terminal.drain(..excess);
        }
        self.terminal_inputs = terminal.into();

        // A consumed message is referenced by its watermark; only the pending queue stays resident.
        let consumed_messages = self.consumed_messages;
        // The admitted sequence outlives the resident queue: a message that leaves the queue as
        // consumed must never release its sequence to a later message.
        self.inbox_sequence = self
            .inbox_sequence
            .max(self.inbox.last().map_or(0, |record| record.sequence))
            .max(consumed_messages);
        // Consumed messages leave only their minimal identity behind: a repeated delivery of the
        // same stable id is answered by digest instead of being delivered a second time. The ledger
        // is a fixed window over the newest entries, so it never accumulates a full history. A
        // watermark below the oldest resident sequence consumes nothing, so neither the shared
        // inbox version nor the ledger is walked or replaced then.
        //
        // The resident inbox keeps message identities unique, so a consumed record can only already
        // be known through the bounded previous ledger. Comparing each record against that fixed
        // window keeps one consumption linear in the consumed count. Only the newest window
        // survives either way, so only the newest candidates ever need an identity digest.
        if self
            .inbox
            .first()
            .is_some_and(|record| record.sequence <= consumed_messages)
        {
            let consumed = self.inbox.remove_through(consumed_messages);
            let ledger = {
                let previous = self.consumed_message_identities.as_ref();
                let known: std::collections::HashSet<&str> = previous
                    .iter()
                    .map(|identity| identity.id.as_str())
                    .collect();
                let capacity = CONSUMED_MESSAGE_LEDGER_CAPACITY;
                let mut candidates: std::collections::VecDeque<&inbox::InboxRecord> =
                    std::collections::VecDeque::with_capacity(capacity.min(consumed.len()));
                for record in &consumed {
                    if known.contains(record.message.id.as_str()) {
                        continue;
                    }
                    if candidates.len() == capacity {
                        candidates.pop_front();
                    }
                    candidates.push_back(record.as_ref());
                }
                let kept_previous = previous.len().min(capacity - candidates.len());
                let mut ledger = Vec::with_capacity(kept_previous + candidates.len());
                ledger.extend(previous[previous.len() - kept_previous..].iter().cloned());
                for record in candidates {
                    ledger.push(inbox::MessageIdentity::from_record(record));
                }
                ledger
            };
            self.consumed_message_identities = ledger.into();
        }

        // A result is undelivered until its inbox message reaches model context. Only sequences past
        // the consumption watermark stay resident, so the identity index answers each delivery
        // instead of rebuilding the whole undelivered set from the queue.
        let inbox = self.inbox.clone();
        let consumed = self.consumed_messages;
        let resident_delivery = |delivery: &ToolDelivery| match &delivery.target {
            ToolDeliveryTarget::Inbox { message_id } => inbox
                .get_by_id(message_id.as_str())
                .is_some_and(|record| record.sequence > consumed),
            ToolDeliveryTarget::Nested { .. } => {
                // A recovered parent no longer has a future to receive the original child's
                // result. Keep its material with its pending recovery report through admission.
                inbox
                    .get_by_id(&current::recovered_nested_report_id(&delivery.call_id))
                    .is_some_and(|record| record.sequence > consumed)
            }
            ToolDeliveryTarget::CallResult => false,
        };
        // A settled result is committed history: the complete delivery stays in the matching effect
        // batch inside the bounded live [`EffectWindow`], so the snapshot keeps only the results
        // still owed to model context instead of a checkpoint-visible payload ledger.
        retain_arc_slice(&mut self.deliveries, |delivery| resident_delivery(delivery));

        let undelivered_calls = self
            .deliveries
            .iter()
            .map(|delivery| delivery.call_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        // A task is resident only while it is running or its result is still owed to model context;
        // every finished task leaves only a bounded terminal fact behind.
        let mut terminal_tasks = self.terminal_tasks.to_vec();
        for (id, record) in self.tasks.iter() {
            if !record.status.is_terminal()
                || undelivered_calls.contains(record.call_id.as_str())
                || terminal_tasks.iter().any(|previous| previous.id == *id)
            {
                continue;
            }
            terminal_tasks.push(record.clone());
        }
        self.tasks.retain(|_, record| {
            !record.status.is_terminal() || undelivered_calls.contains(record.call_id.as_str())
        });
        let task_excess = terminal_tasks
            .len()
            .saturating_sub(TERMINAL_TASK_LEDGER_CAPACITY);
        if task_excess > 0 {
            terminal_tasks.drain(..task_excess);
        }
        self.terminal_tasks = terminal_tasks.into();

        let live_tasks = self
            .tasks
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        // A permission is resident only while its owning task is live; a settled decision is
        // committed history inside the bounded live [`EffectWindow`], so an identical retry replays
        // it from there without a checkpoint-visible payload ledger and without a new lease.
        self.permissions
            .retain(|_, record| live_tasks.contains(record.task_id.as_str()));
        Ok(())
    }
}

/// Rebuilds a shared slice only when at least one element is dropped, so an unchanged slice keeps
/// its identity for commit diffing.
fn retain_arc_slice<T: Clone>(slice: &mut Arc<[T]>, keep: impl Fn(&T) -> bool) {
    if slice.iter().all(&keep) {
        return;
    }
    *slice = slice
        .iter()
        .filter(|item| keep(item))
        .cloned()
        .collect::<Vec<_>>()
        .into();
}

/// Drops the transient complete facts from every resident attempt.
///
/// The effect batch is the only copy of an attempt's terminal outcome and frozen request facts, so
/// the resident snapshot keeps nothing but the lightweight identity, status and usage. The slice
/// keeps its identity when no attempt carried facts, so commit diffing still sees an unchanged set.
fn clear_attempt_facts(attempts: &mut Arc<[RequestAttempt]>) {
    if attempts.iter().all(|attempt| attempt.facts.is_none()) {
        return;
    }
    *attempts = attempts
        .iter()
        .cloned()
        .map(|mut attempt| {
            attempt.facts = None;
            attempt
        })
        .collect::<Vec<_>>()
        .into();
}

pub use crate::model::ModelUsageOrigin;

/// Complete current facts from a stable host source. Empty content explicitly invalidates it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeFact {
    pub source_id: String,
    pub content: Vec<ContextContent>,
}

pub use crate::context::{ContextReplacementReason, ReplaceContext};

/// An immutable context replacement fact; prior content remains available for history replay.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextReplacement {
    pub reason: ContextReplacementReason,
    pub previous: ContextSnapshot,
    pub current: ContextSnapshot,
    pub previous_private_context: Option<OpaquePayload>,
}

/// Durable fact that this Thread still owes work because execution was interrupted.
///
/// The token names owed work and its interruption source without copying content. Resume
/// consumes it at acceptance, and a later pause or cold activation issues a fresh token.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationPoint {
    /// One-shot identity; current owners issue a fresh UUID for each new pause.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_turn_id: Option<String>,
    /// `None` when the interruption did not establish a reason; core never invents one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ContinuationReason>,
    pub created_at: i64,
}

impl ContinuationPoint {
    /// Builds the point an interruption establishes.
    ///
    /// The identity is derived from the commit that forms the point and from its source, so two
    /// settlements of the same fact produce the same identity and a later interruption of the same
    /// work cannot reuse an identity that already answered a receipt.
    pub fn new(
        commit_sequence: u64,
        source: &str,
        source_turn_id: Option<String>,
        reason: Option<ContinuationReason>,
    ) -> Self {
        Self {
            id: format!("continuation:{commit_sequence}:{source}"),
            source_turn_id,
            reason,
            created_at: crate::time::unix_seconds(),
        }
    }

    /// Whether this point already expresses the same interruption the caller would form.
    ///
    /// Settling an already settled state, or re-forming the point of the same stop, must not answer
    /// with a new identity, so the comparison is on the facts the point stands for.
    pub fn same_fact(
        &self,
        source_turn_id: Option<&str>,
        reason: Option<ContinuationReason>,
    ) -> bool {
        self.source_turn_id.as_deref() == source_turn_id && self.reason == reason
    }
}

/// Why a continuation point exists. Only reasons the interruption itself established are recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContinuationReason {
    /// The user stopped the execution.
    UserStop,
    /// The host shut the Thread down with work still owed.
    HostShutdown,
    /// Recovery found work interrupted by a process that is gone.
    ProcessInterrupted,
    /// Execution stopped at its model step budget.
    StepLimit,
    /// Execution failed with a typed error.
    ExecutionFailed,
}

/// One execution this owner owns, from work selection until it is settled.
///
/// The identity is what a product names when it stops that execution: the newest Turn, the snapshot
/// and `activeTurn` cannot substitute for it, because the work may still be preparing and no Turn
/// record may exist yet.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveExecution {
    pub id: String,
    pub phase: ExecutionPhase,
    /// Filled once the execution really entered a Turn; the identity does not change then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

/// Where an execution currently is; preparation phases are stoppable exactly like a running Turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExecutionPhase {
    /// Work was selected; no Turn record and no storage wait exist yet.
    #[serde(alias = "awaitingAdmission")]
    Preparing,
    /// Waiting for actual storage or output capacity.
    AwaitingStorage,
    /// The Turn is executing inside the owner.
    Running,
    /// A Program or a new event is needed before the next model request.
    Waiting,
    /// A stop was accepted and this execution is settling.
    Stopping,
}

/// Owner lifecycle, independent of product modes and workflows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum ThreadLifecycle {
    #[default]
    Open,
    Closing,
    Closed,
}

/// Current resource cleanup progress; errors retain their original typed causes.
#[derive(Debug, Clone, Default)]
pub struct ToolCleanupState {
    pub pending: usize,
    pub failures: Vec<ToolCleanupFailure>,
}

#[derive(Debug, Clone)]
pub struct ToolCleanupFailure {
    pub tool_id: String,
    pub error: Arc<crate::tool::opaque::ToolError>,
}

/// An admitted model request and its lightweight resident status.
///
/// The complete terminal outcome and the frozen request facts are committed into the
/// [`super::ThreadEffectBatch`] of the commit that produced them, which is their only durable copy.
/// The resident attempt keeps only what live execution still needs: its identity, the context
/// revision it was frozen at, its status and the usage observed for it. The frozen tool
/// declarations, provider request metadata, tool projection and produced step are never retained
/// here, so the snapshot never keeps a second copy of an attempt's bodies.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestAttempt {
    pub turn_id: String,
    pub attempt_id: String,
    pub retry_of: Option<String>,
    /// Context revision the request was frozen at; a retry requires the current revision to match.
    pub input_revision: u64,
    pub status: AttemptStatus,
    /// Usage observed for this attempt, including cancelled and rejected responses.
    ///
    /// Kept as a plain resident value because execution and the next context preparation still read
    /// the newest request's accounting after the matching effect has been handed off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::model::ModelUsage>,
    /// Complete request facts, handed off by the commit that exports them and never persisted.
    ///
    /// [`ThreadSnapshot::retain_live_facts`] clears this on every commit, so it lives only for the
    /// single commit that turns this attempt's status into an effect batch.
    #[serde(skip)]
    pub(crate) facts: Option<AttemptFacts>,
}

/// Complete, non-resident facts of one model attempt.
///
/// These are exactly the fields the durable [`super::ThreadEffectBatch`] must carry for history,
/// calls and product observation. They are retained only until the commit that exports them and are
/// dropped from the resident snapshot by [`ThreadSnapshot::retain_live_facts`], which is why they
/// are not a second checkpoint-visible copy of an attempt's bodies.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttemptFacts {
    #[serde(default)]
    pub input_record_count: usize,
    #[serde(default)]
    pub input_hash: Option<String>,
    #[serde(default)]
    pub request_metadata: Option<OpaquePayload>,
    #[serde(default)]
    pub usage_binding: Option<crate::model::ModelUsageBinding>,
    #[serde(default)]
    pub tool_projection: Option<OpaquePayload>,
    pub tools: Arc<[ModelToolDeclaration]>,
    pub outcome: AttemptOutcome,
    pub input_estimate: Option<crate::model::TokenEstimate>,
}

/// Lightweight resident status of one attempt, without any provider body.
///
/// The status is what retry, correction, duplicate-call rejection and recovery read; the complete
/// outcome it was derived from stays in the matching effect batch.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum AttemptStatus {
    /// The provider call is in flight.
    Running,
    /// The provider call was interrupted by a runtime restart.
    Interrupted,
    /// The provider returned a canonical step that was committed.
    Committed,
    /// The provider call failed before a canonical response; retryable.
    Failed,
    /// The request was cancelled; retryable.
    Cancelled,
    /// The provider response was rejected before any tool ran.
    Rejected { reason: ModelOutputViolation },
}

impl AttemptStatus {
    /// Derives the resident status of one complete attempt outcome.
    pub fn from_outcome(outcome: &AttemptOutcome) -> Self {
        match outcome {
            AttemptOutcome::Running => Self::Running,
            AttemptOutcome::Interrupted => Self::Interrupted,
            AttemptOutcome::Committed(_) => Self::Committed,
            AttemptOutcome::Failed(_) => Self::Failed,
            AttemptOutcome::Cancelled { .. } => Self::Cancelled,
            AttemptOutcome::Rejected { reason, .. } => Self::Rejected {
                reason: reason.clone(),
            },
        }
    }

    /// The complete outcome an effect batch records for a status that carries no provider body.
    ///
    /// A terminal status always has its complete facts resident until its own commit exports them,
    /// so only the body-less outcomes of live execution are ever reconstructed from status.
    pub(crate) fn body_less_outcome(&self) -> Option<AttemptOutcome> {
        match self {
            Self::Running => Some(AttemptOutcome::Running),
            Self::Interrupted => Some(AttemptOutcome::Interrupted),
            Self::Committed | Self::Failed | Self::Cancelled | Self::Rejected { .. } => None,
        }
    }
}

/// Usage observed for one complete attempt outcome.
pub(crate) fn attempt_outcome_usage(outcome: &AttemptOutcome) -> Option<&crate::model::ModelUsage> {
    match outcome {
        AttemptOutcome::Running | AttemptOutcome::Interrupted => None,
        AttemptOutcome::Committed(output) | AttemptOutcome::Rejected { output, .. } => {
            Some(&output.usage)
        }
        AttemptOutcome::Failed(error) => Some(&error.usage),
        AttemptOutcome::Cancelled { result } => Some(match result {
            Ok(output) => &output.usage,
            Err(error) => &error.usage,
        }),
    }
}

/// A provider result only becomes canonical through a Thread commit.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum AttemptOutcome {
    Running,
    Interrupted,
    Committed(ModelStepOutput),
    Cancelled {
        result: Result<ModelStepOutput, Arc<ModelError>>,
    },
    Failed(Arc<ModelError>),
    Rejected {
        output: ModelStepOutput,
        reason: ModelOutputViolation,
    },
}

impl RequestAttempt {
    /// Creates a body-free execution record for replay and checkpoint construction.
    pub fn new(
        turn_id: String,
        attempt_id: String,
        input_revision: u64,
        status: AttemptStatus,
    ) -> Self {
        Self {
            turn_id,
            attempt_id,
            input_revision,
            status,
            retry_of: None,
            usage: None,
            facts: None,
        }
    }
    /// Creates a lightweight resident record from a complete attempt outcome.
    pub fn from_outcome_summary(
        turn_id: String,
        attempt_id: String,
        retry_of: Option<String>,
        input_revision: u64,
        outcome: &AttemptOutcome,
    ) -> Self {
        Self {
            turn_id,
            attempt_id,
            retry_of,
            input_revision,
            status: AttemptStatus::from_outcome(outcome),
            usage: attempt_outcome_usage(outcome).cloned(),
            facts: None,
        }
    }

    /// Returns usage observed for this attempt, including cancelled and rejected responses.
    pub fn usage(&self) -> Option<&crate::model::ModelUsage> {
        self.usage.as_ref()
    }
}

/// Exact reason a provider response was rejected before tool execution.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ModelOutputViolation {
    #[error("model attempt identity mismatch: expected {expected}, got {actual}")]
    AttemptIdentity { expected: String, actual: String },
    #[error("model context revision mismatch: expected {expected}, got {actual}")]
    ContextRevision { expected: u64, actual: u64 },
    /// Historical rejected-attempt fact; current execution reports revocation per tool call.
    #[error("frozen tool execution authorization was revoked during model execution")]
    ToolPermissionRevoked,
    #[error("model called unknown tool {tool_id} (call {call_id})")]
    UnknownTool { tool_id: String, call_id: String },
    #[error("model tool call {call_id} was rejected: {rejection}")]
    ToolCallRejected {
        call_id: String,
        rejection: crate::model::ModelToolCallRejection,
    },
    #[error("model returned an empty tool call identity")]
    EmptyCallIdentity,
    #[error("model reused tool call identity {call_id}")]
    DuplicateCallIdentity { call_id: String },
    #[error(
        "tools {tool_ids:?} require an exclusive response; no tools in this batch were executed"
    )]
    SoloBatch { tool_ids: Vec<String> },
}

impl ModelOutputViolation {
    /// Whether the model can correct this rejection within the host's model-step policy.
    pub(super) fn is_correctable(&self) -> bool {
        matches!(
            self,
            Self::UnknownTool { .. } | Self::ToolCallRejected { .. } | Self::SoloBatch { .. }
        )
    }

    pub(super) fn correction_feedback(&self) -> String {
        format!(
            "No tools in this batch were executed. This batch produced no tool side effects. Rejection: {self}. Generate a corrected response using the committed results. Select tool names exactly from the declarations in this request and follow their function parameter schemas or custom input formats. Do not repeat completed tool calls."
        )
    }
}

/// Actual destination of a tool's frozen model projection.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum ToolDeliveryTarget {
    #[default]
    CallResult,
    Nested {
        parent_call_id: String,
    },
    Inbox {
        message_id: String,
    },
}

/// The complete tool result committed with its original call identity.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(from = "ToolDeliveryWire", into = "ToolDeliveryWire")]
pub struct ToolDelivery {
    pub target: ToolDeliveryTarget,
    pub call_id: String,
    pub tool_id: String,
    pub output: crate::tool::ToolOutput,
    pub delivered_context: Vec<ContextContent>,
    pub outcome: ToolOutcome,
    /// Failure observed by the owner before cancellation determined the actual terminal state.
    pub cancellation_cause: Option<Arc<crate::tool::opaque::ToolError>>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolDeliveryWire {
    #[serde(default)]
    target: ToolDeliveryTarget,
    call_id: String,
    tool_id: String,
    output: crate::tool::ToolOutput,
    /// An omitted delivery is identical to the author's content; an explicit empty list remains empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivered_context: Option<Vec<ContextContent>>,
    outcome: ToolOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cancellation_cause: Option<Arc<crate::tool::opaque::ToolError>>,
}

impl From<ToolDelivery> for ToolDeliveryWire {
    fn from(delivery: ToolDelivery) -> Self {
        Self {
            target: delivery.target,
            call_id: delivery.call_id,
            tool_id: delivery.tool_id,
            delivered_context: (delivery.delivered_context != delivery.output.content())
                .then_some(delivery.delivered_context),
            output: delivery.output,
            outcome: delivery.outcome,
            cancellation_cause: delivery.cancellation_cause,
        }
    }
}

impl From<ToolDeliveryWire> for ToolDelivery {
    fn from(wire: ToolDeliveryWire) -> Self {
        Self {
            target: wire.target,
            call_id: wire.call_id,
            tool_id: wire.tool_id,
            delivered_context: wire
                .delivered_context
                .unwrap_or_else(|| wire.output.content().to_vec()),
            output: wire.output,
            outcome: wire.outcome,
            cancellation_cause: wire.cancellation_cause,
        }
    }
}

/// Execution facts are typed and cannot be forged through result payload content.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum ToolOutcome {
    Succeeded,
    Cancelled,
    TimedOut,
    Interrupted,
    Failed(Arc<crate::tool::opaque::ToolError>),
}

impl ToolOutcome {
    pub fn diagnostic(&self) -> Option<pl_agent_tool::ToolDiagnostic> {
        let error = match self {
            Self::Succeeded => return None,
            Self::Failed(error) => return Some(error.diagnostic()),
            Self::Cancelled => ThreadError::Cancelled,
            Self::TimedOut => ThreadError::TaskTimedOut,
            Self::Interrupted => ThreadError::TaskInterrupted,
        };
        Some(error.tool_diagnostic())
    }
}

/// One execution's terminal fact after the Thread owner committed its delivery.
#[derive(Debug)]
pub struct ToolCompletion {
    pub(super) outcome: ToolOutcome,
    pub(super) output: Option<crate::tool::ToolOutput>,
    pub(super) cancellation_cause: Option<Arc<crate::tool::opaque::ToolError>>,
}

impl ToolCompletion {
    pub fn outcome(&self) -> &ToolOutcome {
        &self.outcome
    }

    /// The author's output, including any partial result supplied before cancellation or failure.
    pub fn output(&self) -> Option<&crate::tool::ToolOutput> {
        self.output.as_ref()
    }

    /// A typed error observed by the owner, including a source superseded by cancellation.
    pub fn error(&self) -> Option<&crate::tool::opaque::ToolError> {
        match &self.outcome {
            ToolOutcome::Failed(error) => Some(error),
            _ => self.cancellation_cause.as_deref(),
        }
    }
}

/// One step's supplied input. Retry uses a new attempt identity and may omit new content.
#[derive(Debug)]
pub struct StepInput {
    pub turn_id: String,
    pub attempt_id: String,
    pub content: Vec<ContextContent>,
    pub cancellation: CancellationToken,
}

/// Host-selected model step policy; usage remains observable without a stopping budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelStepLimit {
    Unlimited,
    Limited(std::num::NonZeroU32),
}
impl ModelStepLimit {
    pub(super) fn reached(self, completed: u32) -> bool {
        match self {
            Self::Unlimited => false,
            Self::Limited(limit) => completed >= limit.get(),
        }
    }
}

/// A Turn executed by the same owner that holds model and tool instances.
#[derive(Debug)]
pub struct TurnInput {
    pub turn_id: String,
    pub attempt_prefix: String,
    pub content: Vec<ContextContent>,
    pub max_model_steps: crate::thread::ModelStepLimit,
    pub cancellation: CancellationToken,
}

/// Terminal reason for a successfully observed Turn execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnOutcome {
    Completed,
    WaitingInteraction,
    StepLimit,
}

/// Durable Turn execution state, independent of provider response status.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind",
    content = "value"
)]
pub enum TurnState {
    Running,
    Finished(TurnOutcome),
    Cancelled,
    Interrupted,
    Failed {
        description: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_failure: Option<Box<crate::model::ModelFailureFacts>>,
    },
}

/// One accepted bounded Turn and its final disposition.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnRecord {
    /// Measured execution time; interrupted recovery may have no final duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    /// Input whose execution opened this Turn, including attempts that fail before model admission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_id: Option<String>,
    pub turn_id: String,
    pub state: TurnState,
    pub model_steps: u32,
}

/// Observed final model step plus the reason no further inference was started.
#[derive(Debug, Clone)]
pub struct TurnCompletion {
    pub model_steps: u32,
    pub outcome: TurnOutcome,
    pub last_output: ModelStepOutput,
}

/// Admission policy selected by the host; it never interprets provider-specific content.
#[derive(Debug, Clone, Copy, Default)]
pub enum ContextCapacity {
    #[default]
    Unbounded,
    RequireExact {
        max_input_tokens: u64,
    },
    AcceptApproximate {
        max_input_tokens: u64,
    },
    AllowUnknown {
        max_input_tokens: u64,
    },
}

impl ContextCapacity {
    pub(super) fn admit(
        self,
        estimate: Option<crate::model::TokenEstimate>,
    ) -> Result<(), ThreadError> {
        use crate::model::EstimateAccuracy;
        let (limit, accepts_approximate, accepts_unknown) = match self {
            Self::Unbounded => return Ok(()),
            Self::RequireExact { max_input_tokens } => (max_input_tokens, false, false),
            Self::AcceptApproximate { max_input_tokens } => (max_input_tokens, true, false),
            Self::AllowUnknown { max_input_tokens } => (max_input_tokens, true, true),
        };
        match estimate {
            None if !accepts_unknown => Err(ThreadError::UnknownCapacity),
            Some(estimate)
                if estimate.accuracy == EstimateAccuracy::LowerBound
                    && estimate.tokens <= limit
                    && !accepts_unknown =>
            {
                Err(ThreadError::UnknownCapacity)
            }
            Some(estimate)
                if estimate.accuracy != EstimateAccuracy::Exact && !accepts_approximate =>
            {
                Err(ThreadError::UnknownCapacity)
            }
            Some(estimate) if estimate.tokens > limit => {
                Err(ThreadError::ContextCapacity { estimate, limit })
            }
            Some(_) | None => Ok(()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ThreadError {
    #[error("operation is incompatible with the owner driver")]
    InvalidDriver,
    #[error("invalid or unissued event cursor")]
    InvalidEventCursor,
    #[error("stale event cursor. Current confirmed cursor is {confirmed}")]
    StaleEventCursor { confirmed: String },
    #[error(
        "event observation expired before the cursor could be confirmed; retry the same cursor"
    )]
    EventObservationTimeout,
    #[error("Inbox message original is unavailable in this owner")]
    EventOriginalUnavailable,
    #[error("Inbox message reference is invalid for this owner")]
    InvalidEventReference,
    #[error("clientRequestId is invalid or was already used with different input")]
    InvalidExternalRequestId,
    #[error("external request retention capacity reached")]
    ExternalRequestCapacity,
    #[error("wake key {key:?} was not bound to this owner")]
    UnknownWakeKey { key: String },
    #[error("wake key retention capacity reached")]
    WakeKeyCapacity,
    #[error("observation target {target:?} is unknown to this owner")]
    UnknownObservationTarget { target: String },
    #[error("an all-targets observation needs at least one precise target")]
    InvalidJoinCondition,
    #[error("current owner is paused; user-authorized continuation is required")]
    CurrentPaused,
    #[error("user-authorized Current resume failed: {0}")]
    CurrentResume(#[source] Arc<current::CurrentError>),
    #[error("tool registration was rejected and cleanup remains pending: {0}")]
    RejectedTools(#[source] Box<crate::tool::opaque::RejectedTools>),
    #[error("input requires an idle Thread with no pending input")]
    InputRequiresIdle,
    #[error("Turn admission is held by the host")]
    TurnAdmissionHeld,
    #[error("input is being prepared for model admission")]
    InputInUse,
    #[error("a control input carries no user content, so it cannot be built with context")]
    InvalidControlInput,
    #[error("the continuation token is stale")]
    StaleContinuation,
    #[error("input was already consumed")]
    InputConsumed,
    #[error("history cannot be attached after the in-memory event window has discarded commits")]
    HistoryAlreadyEvicted,
    #[error(
        "the Native model request needs run_code, api, task, wait and return_control_now controls"
    )]
    MissingNativeControls,
    #[error("review Turn ended without a valid structured report")]
    RequiredReviewReportMissing,
    #[error("Thread model session is unavailable; replace the model binding to continue")]
    ModelUnavailable,
    #[error("frozen tool permissions were revoked before admission or execution")]
    ToolPermissionRevoked,
    #[error("task control is not granted to this tool")]
    TaskAccessDenied,
    #[error("task control caller is no longer running")]
    TaskAccessExpired,
    #[error("invalid tool arguments: {0}")]
    InvalidToolArguments(#[source] Arc<crate::tool::opaque::ToolError>),
    #[error("tool binding does not support this execution mode")]
    InvalidExecutionMode,
    #[error(transparent)]
    ProcessAdmission(#[from] Arc<crate::tool::opaque::ProcessAdmissionError>),
    #[error("requested domain differs from the process's original domain")]
    ProcessDomainMismatch,
    #[error("requested task result is not available")]
    TaskNotAvailable,
    #[error("task deadline elapsed")]
    TaskTimedOut,
    #[error("task execution was interrupted")]
    TaskInterrupted,
    #[error("a task cannot wait for itself or a dependency on itself")]
    TaskSelfWait,
    #[error("task wait duration cannot be represented by the monotonic clock")]
    InvalidWaitTimeout,
    #[error("Thread owner is closed")]
    Closed,
    #[error("request cancelled")]
    Cancelled,
    #[error("request identity is empty or was already admitted")]
    InvalidIdentity,
    #[error("extension {id} revision conflict: expected {expected:?}, actual {actual:?}")]
    ExtensionConflict {
        id: String,
        expected: Option<u64>,
        actual: Option<u64>,
    },
    #[error("runtime resource candidate no longer matches its owner or desired revision")]
    StaleRuntimeBundle,
    #[error("runtime resource installation failed: {0}")]
    RuntimeInstallation(#[source] Arc<ThreadError>),
    #[error("model output does not match the admitted request")]
    InvalidOutput,
    #[error("tool execution metadata must name a domain and match any previous report")]
    InvalidToolExecutionMetadata,
    #[error(transparent)]
    ModelOutput(#[from] ModelOutputViolation),
    #[error("task {task_id:?} was not found in this Thread")]
    TaskNotFound { task_id: String },
    #[error("context revision exhausted")]
    RevisionExhausted,
    #[error("context revision conflict: expected {expected}, actual {actual}")]
    ContextConflict { expected: u64, actual: u64 },
    #[error("context contains an empty or duplicate record identity")]
    InvalidContext,
    #[error("Thread persistence is blocked: {0}")]
    Storage(#[source] Arc<cold::ColdStoreError>),
    #[error(
        "storage recovery generation {requested} does not match the recorded fault generation {recorded}"
    )]
    StaleStorageRecovery { requested: u64, recorded: u64 },
    #[error(
        "storage recovery is not durable yet: durable sequence {durable} has not reached the required fence {required}"
    )]
    StorageRecoveryPending { durable: u64, required: u64 },
    /// The backend that reported this fault generation has not verified its recovery yet.
    ///
    /// A generation the backend itself named is only recovered once that same backend reports the
    /// generation's own recovery: a retry that landed for an older generation, or a queue that
    /// merely stopped reporting an error, must never stand in for the newer fault.
    #[error("storage recovery of generation {generation} is not verified by the backend yet")]
    StorageRecoveryUnverified { generation: u64 },
    #[error("model did not provide an estimate with the required accuracy")]
    UnknownCapacity,
    #[error("model input estimate {estimate:?} exceeds capacity {limit}")]
    ContextCapacity {
        estimate: crate::model::TokenEstimate,
        limit: u64,
    },
    #[error("invalid context relationships: {0}")]
    Context(#[from] crate::context::ContextError),
    #[error("tool call is missing or already delivered")]
    MissingCall,
    #[error("pending tool calls must be delivered before another model step")]
    PendingTools,
    #[error("a host interaction must be resolved before model execution can continue")]
    PendingInteraction,
    #[error("tool execution failed: {0}")]
    Tool(#[source] Arc<crate::tool::opaque::ToolError>),
    #[error("invalid tool registry: {0}")]
    Registry(#[from] crate::tool::opaque::RegistryError),
    #[error("model operation failed: {0}")]
    Model(#[source] Arc<ModelError>),
    #[error("model operation failed: {primary}; context repair failed: {repair}")]
    ModelRepair {
        #[source]
        primary: Arc<ModelError>,
        repair: Arc<ThreadError>,
    },
}

impl ThreadError {
    /// Stable model-facing error code for Native controls and process capabilities.
    pub fn control_error_code(&self) -> &str {
        match self {
            Self::TaskNotFound { .. } => "not_found",
            Self::TaskAccessDenied | Self::TaskAccessExpired | Self::ToolPermissionRevoked => {
                "permission_denied"
            }
            Self::ProcessAdmission(error) => error.code(),
            Self::ProcessDomainMismatch => "domain_mismatch",
            Self::TaskNotAvailable | Self::Closed => "not_available",
            Self::InvalidToolArguments(_)
            | Self::InvalidExecutionMode
            | Self::InvalidIdentity
            | Self::TaskSelfWait
            | Self::InvalidWaitTimeout
            | Self::ModelOutput(_) => "invalid_argument",
            Self::InvalidDriver => "invalid_driver",
            Self::InvalidEventCursor => "invalid_cursor",
            Self::StaleEventCursor { .. } => "stale_cursor",
            Self::EventObservationTimeout => "observation_timeout",
            Self::EventOriginalUnavailable => "event_original_unavailable",
            Self::InvalidEventReference => "invalid_event_reference",
            Self::InvalidExternalRequestId => "invalid_client_request_id",
            Self::ExternalRequestCapacity => "capacity_unavailable",
            Self::Cancelled => "cancelled",
            Self::TaskTimedOut => "timed_out",
            Self::TaskInterrupted => "interrupted",
            Self::Tool(error) => error.control_error_code(),
            _ => "execution_failed",
        }
    }

    pub fn tool_diagnostic(&self) -> pl_agent_tool::ToolDiagnostic {
        match self {
            Self::Tool(error) => error.diagnostic(),
            _ => pl_agent_tool::ToolDiagnostic::new(self.control_error_code(), self.to_string()),
        }
    }

    pub(crate) fn model_repair_failure(&self) -> crate::model::ModelRepairFailure {
        use crate::model::ModelRepairFailure;
        match self {
            Self::InvalidContext => ModelRepairFailure::InvalidContext,
            Self::Model(_) => ModelRepairFailure::Execution {
                description: self.to_string(),
            },
            Self::Storage(_) => ModelRepairFailure::Storage {
                description: self.to_string(),
            },
            _ => ModelRepairFailure::Preparation {
                description: self.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod collection_tests {
    use super::*;

    #[test]
    fn history_pressure_tracks_the_exact_effect_after_copy_on_write() {
        let mut export = HistoryExport::new(
            Arc::new(ThreadEffectBatch::default()),
            ThreadSnapshot::default(),
            None,
        );
        let size = |export: &HistoryExport| {
            export
                .effect
                .encode()
                .expect("valid effect")
                .content()
                .len() as u64
        };
        let original = size(&export);
        assert_eq!(export.encoded_effect_bytes(), Some(original));
        Arc::make_mut(&mut export.effect).thread_id = "large-\"thread\"-中文".into();
        assert_ne!(size(&export), original);
        assert_eq!(export.encoded_effect_bytes(), Some(size(&export)));
    }

    #[test]
    fn exhausted_collection_pruning_keeps_export_buffers_and_original_members() {
        let record = interactions::InteractionRecord {
            created_at: 1,
            updated_at: 2,
            continuation_id: None,
            request: interactions::InteractionRequest {
                id: "a".into(),
                turn_id: "turn".into(),
                payload: crate::context::OpaquePayload::text("original question"),
            },
            revision: 2,
            state: interactions::InteractionState::Cancelled,
            extension_mutations: vec![],
        };
        let mut state = ThreadSnapshot {
            interaction_collection_revision: u64::MAX,
            interactions: [(record.request.id.clone(), record.clone())].into(),
            interaction_changes: vec![record].into(),
            ..Default::default()
        };
        let exported = state.interaction_changes.clone();
        let original = serde_json::to_value(&state).unwrap();
        assert!(matches!(
            state.retain_live_facts(),
            Err(ThreadError::RevisionExhausted)
        ));
        assert!(Arc::ptr_eq(&exported, &state.interaction_changes));
        assert_eq!(serde_json::to_value(state).unwrap(), original);
    }

    fn inbox_message(id: &str) -> inbox::ThreadMessage {
        inbox::ThreadMessage {
            id: id.to_owned(),
            source_id: "host".into(),
            kind: crate::context::AgentMessageKind::Report,
            payload: crate::context::OpaquePayload::text("body"),
            context: Vec::new(),
        }
    }

    fn inbox_record(sequence: u64, id: &str) -> inbox::InboxRecord {
        inbox::InboxRecord {
            sequence,
            message: inbox_message(id),
        }
    }

    fn inbox_prefix(count: u64) -> Vec<inbox::InboxRecord> {
        (1..=count)
            .map(|sequence| inbox_record(sequence, &format!("message-{sequence:04}")))
            .collect()
    }

    /// Export whose snapshot holds `resident` and whose effect carries `admitted` as this
    /// commit's inbox delta, with the snapshot taken before the live state prunes `consumed`.
    fn inbox_export(
        resident: &[inbox::InboxRecord],
        admitted: &[inbox::InboxRecord],
        consumed: u64,
    ) -> HistoryExport {
        let mut state = ThreadSnapshot {
            consumed_messages: consumed,
            ..Default::default()
        };
        for record in resident {
            assert!(state.inbox.insert(record.clone()));
        }
        HistoryExport::new(
            Arc::new(ThreadEffectBatch {
                inbox: admitted.to_vec().into(),
                ..Default::default()
            }),
            state,
            None,
        )
    }

    #[test]
    fn inbox_structure_estimate_scales_with_admitted_records() {
        let mut previous = inbox_export(&[], &[], 0)
            .retained_bytes()
            .expect("an empty export is measurable");
        for count in [1_u64, 4, 16] {
            let admitted = inbox_prefix(count);
            let current = inbox_export(&admitted, &admitted, 0)
                .retained_bytes()
                .expect("an export with admitted records is measurable");
            assert!(
                current > previous,
                "the estimate grows with {count} admitted records"
            );
            previous = current;
        }
        // Each added record charges one index path copy plus its encoded delta, not the prefix.
        for count in [2_u64, 5, 17] {
            let smaller = inbox_prefix(count - 1);
            let larger = inbox_prefix(count);
            let before = inbox_export(&smaller, &smaller, 0)
                .retained_bytes()
                .expect("measurable");
            let after = inbox_export(&larger, &larger, 0)
                .retained_bytes()
                .expect("measurable");
            let increment = after - before;
            assert!(
                increment >= INBOX_INSERT_STRUCTURE_BYTES,
                "one admitted record must charge the measured structure constant"
            );
            assert!(
                increment <= INBOX_INSERT_STRUCTURE_BYTES + 512,
                "the extra growth is only the small encoded record body"
            );
        }
    }

    #[test]
    fn inbox_structure_estimate_does_not_recharge_a_shared_prefix() {
        // An export whose inbox did not change pays no inbox structure at all, however long the
        // resident prefix is.
        let unchanged = inbox_export(&[], &[], 0)
            .retained_bytes()
            .expect("measurable");
        for prefix in [8_u64, 64, 512] {
            let resident = inbox_prefix(prefix);
            assert_eq!(
                inbox_export(&resident, &[], 0)
                    .retained_bytes()
                    .expect("measurable"),
                unchanged,
                "an unchanged {prefix}-record inbox adds nothing per export"
            );
        }
        // Two adjacent versions differ by exactly one admit, whatever prefix both share.
        let mut increments = Vec::new();
        for prefix in [8_u64, 64, 512] {
            let resident = inbox_prefix(prefix);
            let admitted = inbox_record(prefix + 1, &format!("message-{:04}", prefix + 1));
            let before = inbox_export(&resident, &[], 0)
                .retained_bytes()
                .expect("measurable");
            let mut extended = resident.clone();
            extended.push(admitted.clone());
            let after = inbox_export(&extended, &[admitted], 0)
                .retained_bytes()
                .expect("measurable");
            let increment = after - before;
            assert!(
                increment >= INBOX_INSERT_STRUCTURE_BYTES,
                "one admit charges one shell and one index path copy"
            );
            assert!(
                increment <= INBOX_INSERT_STRUCTURE_BYTES + 512,
                "no shared prefix record is charged again"
            );
            increments.push(increment);
        }
        let smallest = *increments.iter().min().expect("three increments");
        let largest = *increments.iter().max().expect("three increments");
        assert!(
            largest - smallest <= 4,
            "the adjacent-version cost stays one admit plus its few encoded digits, not the \
             shared prefix, whatever its length: {increments:?}"
        );
    }

    #[test]
    fn inbox_structure_estimate_charges_the_consumed_prefix_once() {
        let resident = inbox_prefix(8);
        let unconsumed = inbox_export(&resident, &[], 0)
            .retained_bytes()
            .expect("measurable");
        let consumed = inbox_export(&resident, &[], 3)
            .retained_bytes()
            .expect("measurable");
        assert_eq!(
            consumed - unconsumed,
            3 * INBOX_REMOVE_STRUCTURE_BYTES,
            "three consumed records charge three removal path copies"
        );
        // After the live prune the surviving version no longer carries the consumed prefix, so the
        // next export pays nothing for it again.
        let pruned: Vec<_> = resident
            .iter()
            .filter(|record| record.sequence > 3)
            .cloned()
            .collect();
        let after_prune = inbox_export(&pruned, &[], 3)
            .retained_bytes()
            .expect("measurable");
        assert_eq!(after_prune, unconsumed);
    }

    #[test]
    fn retained_bytes_reuses_one_cached_inbox_estimate() {
        let resident = inbox_prefix(64);
        let admitted = inbox_record(65, "message-65");
        let mut extended = resident.clone();
        extended.push(admitted.clone());
        let mut export = inbox_export(&extended, std::slice::from_ref(&admitted), 3);
        let first = export.retained_bytes().expect("measurable");
        assert_eq!(
            export.retained_bytes(),
            Some(first),
            "the same export answers one cached estimate"
        );
        assert_eq!(export.retained_bytes(), Some(first));
        // Detaching the effect replaces the cached identity, as the encoded length does.
        Arc::make_mut(&mut export.effect).inbox = vec![admitted].into();
        let detached = export.retained_bytes().expect("measurable");
        assert_eq!(
            detached, first,
            "rewriting the same single delta record keeps the same estimate"
        );
        assert_eq!(export.retained_bytes(), Some(detached));
        let encoded_one = export
            .effect
            .encode()
            .expect("valid effect")
            .content()
            .len() as u64;
        Arc::make_mut(&mut export.effect).inbox = Vec::new().into();
        let encoded_none = export
            .effect
            .encode()
            .expect("valid effect")
            .content()
            .len() as u64;
        let emptied = export.retained_bytes().expect("measurable");
        assert_eq!(
            detached - emptied,
            INBOX_INSERT_STRUCTURE_BYTES + (encoded_one - encoded_none),
            "dropping the delta removes one structure constant and the encoded record body"
        );
        assert_eq!(export.retained_bytes(), Some(emptied));
    }
}

#[cfg(test)]
mod inbox_ledger_tests {
    use super::*;
    use std::time::Instant;

    fn message(id: &str) -> inbox::ThreadMessage {
        inbox::ThreadMessage {
            id: id.to_owned(),
            source_id: "host".into(),
            kind: crate::context::AgentMessageKind::Report,
            payload: crate::context::OpaquePayload::text("body"),
            context: Vec::new(),
        }
    }

    fn record_with_id(sequence: u64, id: &str) -> inbox::InboxRecord {
        inbox::InboxRecord {
            sequence,
            message: message(id),
        }
    }

    fn record(sequence: u64) -> inbox::InboxRecord {
        record_with_id(sequence, &format!("message-{sequence:06}"))
    }

    fn identity(sequence: u64) -> inbox::MessageIdentity {
        inbox::MessageIdentity::from_record(&record(sequence))
    }

    fn snapshot_with_prefix(count: u64) -> ThreadSnapshot {
        let mut state = ThreadSnapshot {
            consumed_messages: count,
            ..Default::default()
        };
        for sequence in 1..=count {
            assert!(state.inbox.insert(record(sequence)));
        }
        state
    }

    /// The previous quadratic ledger update, kept here as the reference the bounded linear pass
    /// must reproduce exactly.
    fn legacy_ledger_update(
        previous: &[inbox::MessageIdentity],
        consumed: &[inbox::InboxRecord],
    ) -> Vec<inbox::MessageIdentity> {
        let mut ledger = previous.to_vec();
        for record in consumed {
            if ledger
                .iter()
                .any(|identity| identity.id == record.message.id)
            {
                continue;
            }
            ledger.push(inbox::MessageIdentity::from_record(record));
        }
        let excess = ledger
            .len()
            .saturating_sub(CONSUMED_MESSAGE_LEDGER_CAPACITY);
        if excess > 0 {
            ledger.drain(..excess);
        }
        ledger
    }

    /// `VmRSS` and `VmHWM` of this process in bytes, the same observation the existing queue
    /// reports use; absent on other platforms.
    #[cfg(target_os = "linux")]
    fn process_memory_bytes() -> Option<(u64, u64)> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let mut rss = None;
        let mut hwm = None;
        for line in status.lines() {
            if let Some(value) = line.strip_prefix("VmRSS:") {
                rss = value
                    .split_whitespace()
                    .next()
                    .and_then(|kib| kib.parse::<u64>().ok())
                    .map(|kib| kib * 1024);
            } else if let Some(value) = line.strip_prefix("VmHWM:") {
                hwm = value
                    .split_whitespace()
                    .next()
                    .and_then(|kib| kib.parse::<u64>().ok())
                    .map(|kib| kib * 1024);
            }
        }
        Some((rss?, hwm?))
    }

    #[cfg(not(target_os = "linux"))]
    fn process_memory_bytes() -> Option<(u64, u64)> {
        None
    }

    fn mib(bytes: u64) -> f64 {
        bytes as f64 / (1024.0 * 1024.0)
    }

    #[test]
    fn consuming_a_long_prefix_keeps_only_the_newest_64_identities() {
        for count in [10_000_u64, 100_000] {
            let mut state = snapshot_with_prefix(count);
            let before = process_memory_bytes();
            let started = Instant::now();
            state
                .retain_live_facts()
                .expect("pruning a long prefix succeeds");
            let elapsed = started.elapsed();
            let after = process_memory_bytes();
            let memory = match (before, after) {
                (Some((rss0, hwm0)), Some((rss1, hwm1))) => format!(
                    "VmRSS {:.1}->{:.1} MiB, VmHWM {:.1}->{:.1} MiB",
                    mib(rss0),
                    mib(rss1),
                    mib(hwm0),
                    mib(hwm1)
                ),
                _ => "memory counters unavailable".to_owned(),
            };
            eprintln!("consumed {count} records in {elapsed:?}; {memory}");

            // The pending queue drained and the watermark never regressed.
            assert!(state.inbox.is_empty(), "count={count} pending cleared");
            assert_eq!(state.consumed_messages, count);
            assert_eq!(state.inbox_sequence, count);
            // The bounded ledger keeps exactly the newest window in admission order.
            let ledger = state.consumed_message_identities.as_ref();
            assert_eq!(
                ledger.len(),
                CONSUMED_MESSAGE_LEDGER_CAPACITY,
                "count={count} keeps one bounded window"
            );
            let window = CONSUMED_MESSAGE_LEDGER_CAPACITY as u64;
            for (offset, stored) in ledger.iter().enumerate() {
                let sequence = count - window + offset as u64 + 1;
                let expected = identity(sequence);
                assert_eq!(stored.sequence, sequence);
                assert_eq!(stored.id, expected.id);
                assert_eq!(stored.digest, expected.digest);
            }
            assert!(
                ledger
                    .windows(2)
                    .all(|pair| pair[0].sequence < pair[1].sequence),
                "count={count} keeps admission order"
            );
            // The newest window answers a repeat by digest; a conflicting body would not match.
            let newest = ledger.last().expect("the window keeps 64 entries");
            let repeat = identity(count);
            assert_eq!(repeat.id, newest.id);
            assert_eq!(repeat.digest, newest.digest);
            let conflicting = inbox::ThreadMessage {
                id: newest.id.clone(),
                source_id: "host".into(),
                kind: crate::context::AgentMessageKind::Report,
                payload: crate::context::OpaquePayload::text("different body"),
                context: Vec::new(),
            };
            assert_ne!(conflicting.digest(), newest.digest);
            // Identities older than the window were pruned: those stay the durable history path.
            for pruned in [1_u64, count - window] {
                let pruned_id = format!("message-{pruned:06}");
                assert!(
                    ledger.iter().all(|stored| stored.id != pruned_id),
                    "count={count} pruned {pruned_id}"
                );
            }
            // Pruning an already drained snapshot leaves the ledger version untouched.
            let unchanged = state.consumed_message_identities.clone();
            state
                .retain_live_facts()
                .expect("an already pruned snapshot stays valid");
            assert!(Arc::ptr_eq(&unchanged, &state.consumed_message_identities));
            assert!(
                elapsed < std::time::Duration::from_secs(60),
                "count={count} stayed linear: {elapsed:?}"
            );
        }
    }

    #[test]
    fn consumed_ledger_matches_the_legacy_window_across_prefixes() {
        for count in [1_u64, 63, 64, 65, 130, 512] {
            for previous in [0_usize, 1, 40, 63, 64] {
                let old: Vec<inbox::MessageIdentity> = (1..=previous as u64)
                    .map(|sequence| inbox::MessageIdentity {
                        id: format!("legacy-{sequence:06}"),
                        digest: format!("sha256:{sequence:064x}"),
                        sequence,
                    })
                    .collect();
                let prefix: Vec<inbox::InboxRecord> = (1..=count)
                    .map(|sequence| record_with_id(sequence, &format!("fresh-{sequence:06}")))
                    .collect();
                let mut state = ThreadSnapshot {
                    consumed_messages: count,
                    consumed_message_identities: old.clone().into(),
                    ..Default::default()
                };
                for record in &prefix {
                    assert!(state.inbox.insert(record.clone()));
                }
                state.retain_live_facts().expect("pruning succeeds");
                assert_eq!(
                    state.consumed_message_identities.as_ref(),
                    legacy_ledger_update(&old, &prefix).as_slice(),
                    "count={count} previous={previous}"
                );
                assert!(
                    state.consumed_message_identities.len() <= CONSUMED_MESSAGE_LEDGER_CAPACITY
                );
                assert!(state.inbox.is_empty());
                assert_eq!(state.consumed_messages, count);
            }
        }
    }

    #[test]
    fn consumed_record_already_in_the_ledger_keeps_its_old_entry() {
        let mut state = ThreadSnapshot {
            consumed_messages: 3,
            ..Default::default()
        };
        let prefix: Vec<inbox::InboxRecord> = (1..=3)
            .map(|sequence| record_with_id(sequence, &format!("fresh-{sequence:06}")))
            .collect();
        for record in &prefix {
            assert!(state.inbox.insert(record.clone()));
        }
        let old = vec![inbox::MessageIdentity {
            id: "fresh-000002".into(),
            digest: "sha256:previous".into(),
            sequence: 99,
        }];
        state.consumed_message_identities = old.clone().into();
        state.retain_live_facts().expect("pruning succeeds");
        assert_eq!(
            state.consumed_message_identities.as_ref(),
            legacy_ledger_update(&old, &prefix).as_slice()
        );
        assert_eq!(state.consumed_message_identities.len(), 3);
        assert_eq!(state.consumed_message_identities[0], old[0]);
        assert_eq!(state.consumed_message_identities[1].id, "fresh-000001");
        assert_eq!(state.consumed_message_identities[2].id, "fresh-000003");
    }

    #[test]
    fn repeated_consumption_slides_the_bounded_window() {
        let mut state = snapshot_with_prefix(200);
        state.consumed_messages = 150;
        state.retain_live_facts().expect("first prune succeeds");
        assert_eq!(state.consumed_message_identities.len(), 64);
        assert_eq!(state.consumed_message_identities[0].sequence, 150 - 63);
        assert_eq!(state.consumed_message_identities[63].sequence, 150);
        assert_eq!(state.inbox.len(), 50);
        state.consumed_messages = 160;
        state.retain_live_facts().expect("second prune succeeds");
        let ledger = state.consumed_message_identities.as_ref();
        assert_eq!(ledger.len(), 64);
        for (offset, stored) in ledger.iter().enumerate() {
            let sequence = 160 - 63 + offset as u64;
            let expected = identity(sequence);
            assert_eq!(stored.sequence, sequence);
            assert_eq!(stored.id, expected.id);
            assert_eq!(stored.digest, expected.digest);
        }
        assert_eq!(state.inbox.len(), 40);
        assert_eq!(state.consumed_messages, 160);
        assert_eq!(state.inbox_sequence, 200);
    }
}
