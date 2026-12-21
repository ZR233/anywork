//! Durable opaque messages and owner-assigned consumption watermarks.
use super::*;
use std::ops::Bound;

/// Producer-selected message content. Context attribution remains Runtime, never Instruction.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMessage {
    pub id: String,
    pub source_id: String,
    #[serde(
        default,
        skip_serializing_if = "crate::context::AgentMessageKind::is_unclassified"
    )]
    pub kind: crate::context::AgentMessageKind,
    pub payload: OpaquePayload,
    pub context: Vec<ContextContent>,
}

/// Ordered accepted message retained independently of model delivery.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxRecord {
    pub sequence: u64,
    pub message: ThreadMessage,
}

pub(super) const PROGRAM_TICK_FORMAT: &str = "pl.core.task-tick";

impl InboxRecord {
    pub fn is_task_completion(&self) -> bool {
        self.message.payload.format() == "pl.core.tool-result-reference"
            && self.message.id.strip_prefix("task-result:") == Some(&self.message.source_id)
    }

    pub fn is_program_tick(&self) -> bool {
        self.message.payload.format() == PROGRAM_TICK_FORMAT
            && self.message.id == format!("task-tick:{}", self.sequence)
    }
}

/// Immutable accepted-message version. Records are shared by handle, so admitting one message
/// path-copies a single entry instead of duplicating the pending prefix an older version holds.
///
/// Both indexes describe the same records: `by_sequence` defines the durable order and `by_id`
/// answers identity lookups without scanning. Only the ordered record array crosses a
/// persistence boundary; the indexes and the retained byte total are rebuilt from it on load.
#[derive(Clone, Debug, Default)]
pub struct InboxRecords(Arc<InboxStorage>);

#[derive(Clone, Debug, Default)]
struct InboxStorage {
    by_sequence: imbl::OrdMap<u64, Arc<InboxRecord>>,
    by_id: imbl::HashMap<Arc<str>, u64>,
    /// Sum of [`record_bytes`] over every record this version holds.
    logical_pending_bytes: u64,
}

impl InboxRecords {
    pub fn len(&self) -> usize {
        self.0.by_sequence.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.by_sequence.is_empty()
    }

    /// Oldest resident record, the next one a consumer may claim.
    pub fn first(&self) -> Option<&InboxRecord> {
        self.0
            .by_sequence
            .get_min()
            .map(|(_, record)| record.as_ref())
    }

    /// Newest resident record, whose sequence is the pending tail.
    pub fn last(&self) -> Option<&InboxRecord> {
        self.0
            .by_sequence
            .get_max()
            .map(|(_, record)| record.as_ref())
    }

    /// Resident record carrying this admission sequence.
    pub fn get_by_sequence(&self, sequence: u64) -> Option<&InboxRecord> {
        self.0.by_sequence.get(&sequence).map(Arc::as_ref)
    }

    /// Resident record that accepted this stable message identity.
    pub fn get_by_id(&self, id: &str) -> Option<&InboxRecord> {
        self.get_by_sequence(*self.0.by_id.get(id)?)
    }

    /// Borrowed records in admission order.
    pub fn iter(&self) -> impl Iterator<Item = &InboxRecord> {
        self.0.by_sequence.values().map(Arc::as_ref)
    }

    /// Shared handles to the same records in admission order.
    pub fn iter_shared(&self) -> impl Iterator<Item = Arc<InboxRecord>> {
        self.0.by_sequence.values().cloned()
    }

    /// Records whose sequence is strictly greater than `after`.
    pub fn iter_after(&self, after: u64) -> impl Iterator<Item = &InboxRecord> {
        self.0
            .by_sequence
            .range((Bound::Excluded(after), Bound::Unbounded))
            .map(|(_, record)| record.as_ref())
    }

    /// Records up to and including `through`.
    pub fn iter_through(&self, through: u64) -> impl Iterator<Item = &InboxRecord> {
        self.0
            .by_sequence
            .range((Bound::Unbounded, Bound::Included(through)))
            .map(|(_, record)| record.as_ref())
    }

    /// Copies the resident records, as the retained slice this collection replaced did.
    pub fn to_vec(&self) -> Vec<InboxRecord> {
        self.iter().cloned().collect()
    }

    /// Logical bytes this version retains; see [`record_bytes`] for the counted fields.
    pub fn logical_pending_bytes(&self) -> u64 {
        self.0.logical_pending_bytes
    }

    /// Appends one record under its own sequence, sharing it as a handle.
    pub fn insert(&mut self, record: InboxRecord) -> bool {
        self.insert_shared(Arc::new(record))
    }

    /// Appends one already shared record. Only a sequence past the current tail and an unused
    /// message identity are accepted; otherwise nothing changes. Both indexes then advance
    /// together with the retained byte total.
    pub fn insert_shared(&mut self, record: Arc<InboxRecord>) -> bool {
        let sequence = record.sequence;
        if self
            .0
            .by_sequence
            .get_max()
            .is_some_and(|(tail, _)| sequence <= *tail)
        {
            return false;
        }
        if self.0.by_id.contains_key(record.message.id.as_str()) {
            return false;
        }
        let bytes = record_bytes(&record);
        let inner = Arc::make_mut(&mut self.0);
        inner
            .by_id
            .insert(Arc::from(record.message.id.as_str()), sequence);
        inner.by_sequence.insert(sequence, record);
        inner.logical_pending_bytes = inner.logical_pending_bytes.saturating_add(bytes);
        true
    }

    /// Removes and returns the consumed prefix through `through`, oldest first. A watermark below
    /// the oldest resident sequence consumes nothing and walks no range.
    pub fn remove_through(&mut self, through: u64) -> Vec<Arc<InboxRecord>> {
        let Some((oldest, _)) = self.0.by_sequence.get_min() else {
            return Vec::new();
        };
        if through < *oldest {
            return Vec::new();
        }
        let removed: Vec<Arc<InboxRecord>> = self
            .0
            .by_sequence
            .range((Bound::Unbounded, Bound::Included(through)))
            .map(|(_, record)| Arc::clone(record))
            .collect();
        let bytes = removed.iter().fold(0_u64, |bytes, record| {
            bytes.saturating_add(record_bytes(record))
        });
        let inner = Arc::make_mut(&mut self.0);
        for record in &removed {
            inner.by_sequence.remove(&record.sequence);
            inner.by_id.remove(record.message.id.as_str());
        }
        inner.logical_pending_bytes = inner.logical_pending_bytes.saturating_sub(bytes);
        removed
    }

    /// Rebuilds a version from mapped records, the shape a cold migration needs: dropped records
    /// leave, rewritten ones replace their body, and both indexes are built once from the mapped
    /// order. A mapping error leaves this version untouched.
    ///
    /// The mapper must keep sequences strictly increasing and message identities unique, because
    /// those are the invariants both indexes rely on.
    pub fn try_map_records<E>(
        &self,
        mut map: impl FnMut(&Arc<InboxRecord>) -> Result<Option<Arc<InboxRecord>>, E>,
    ) -> Result<InboxRecords, E> {
        let mut by_sequence = imbl::OrdMap::new();
        let mut by_id = imbl::HashMap::new();
        let mut logical_pending_bytes = 0_u64;
        for record in self.0.by_sequence.values() {
            let Some(mapped) = map(record)? else {
                continue;
            };
            assert!(
                by_sequence
                    .get_max()
                    .is_none_or(|(tail, _)| mapped.sequence > *tail),
                "mapped inbox records must keep strictly increasing sequences"
            );
            assert!(
                !by_id.contains_key(mapped.message.id.as_str()),
                "mapped inbox records must keep unique message identities"
            );
            by_id.insert(Arc::from(mapped.message.id.as_str()), mapped.sequence);
            by_sequence.insert(mapped.sequence, Arc::clone(&mapped));
            logical_pending_bytes = logical_pending_bytes.saturating_add(record_bytes(&mapped));
        }
        Ok(InboxRecords(Arc::new(InboxStorage {
            by_sequence,
            by_id,
            logical_pending_bytes,
        })))
    }
}

impl PartialEq for InboxRecords {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.by_sequence == other.0.by_sequence
    }
}

impl Eq for InboxRecords {}

impl serde::Serialize for InboxRecords {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> serde::Deserialize<'de> for InboxRecords {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let records = Vec::<InboxRecord>::deserialize(deserializer)?;
        let mut restored = Self::default();
        for record in records {
            if !restored.insert(record) {
                return Err(serde::de::Error::custom(
                    "inbox records must carry strictly increasing sequences and unique message \
                     identities",
                ));
            }
        }
        Ok(restored)
    }
}

/// Logical retained bytes of one record, so a version can report its weight without walking the
/// prefix it holds. Counted once per record, and never shared allocation overhead:
///
/// - the record itself: `size_of::<InboxRecord>()`, which already covers the sequence, the
///   message kind and the `context` vector header;
/// - its identities: `message.id` and `message.source_id` UTF-8 bytes;
/// - its payload: the format label bytes plus the exact content bytes
///   (`OpaquePayload::byte_len`, not a serialized envelope);
/// - its context: one `ContextContent` slot per entry plus the entry's own bytes — the text bytes
///   for text, the nested payload format and content for media and opaque entries, and the
///   resource handle's identity and media type for a reference whose material stays with its
///   owner.
fn record_bytes(record: &InboxRecord) -> u64 {
    let message = &record.message;
    let mut bytes = len_bytes(std::mem::size_of::<InboxRecord>());
    bytes = bytes.saturating_add(len_bytes(message.id.len()));
    bytes = bytes.saturating_add(len_bytes(message.source_id.len()));
    bytes = bytes.saturating_add(payload_bytes(&message.payload));
    bytes = bytes.saturating_add(
        len_bytes(std::mem::size_of::<ContextContent>())
            .saturating_mul(len_bytes(message.context.len())),
    );
    for content in &message.context {
        bytes = bytes.saturating_add(content_bytes(content));
    }
    bytes
}

fn payload_bytes(payload: &OpaquePayload) -> u64 {
    len_bytes(payload.format().len()).saturating_add(len_bytes(payload.byte_len()))
}

fn content_bytes(content: &ContextContent) -> u64 {
    match content {
        ContextContent::Text { text } => len_bytes(text.len()),
        ContextContent::Media { payload } | ContextContent::Opaque { payload } => {
            payload_bytes(payload)
        }
        ContextContent::Resource { reference } => {
            len_bytes(reference.id().len()).saturating_add(len_bytes(reference.media_type().len()))
        }
    }
}

fn len_bytes(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// Validates consumption at both the Native admission and External ACK commit points.
pub(super) fn consume_through(
    state: &mut ThreadSnapshot,
    sequence: u64,
) -> Result<(), ThreadError> {
    if sequence < state.consumed_messages || sequence > state.inbox_sequence {
        return Err(ThreadError::InvalidIdentity);
    }
    state.consumed_messages = sequence;
    Ok(())
}

impl ThreadMessage {
    /// Content digest used by the bounded consumed-message ledger for duplicate delivery checks.
    ///
    /// The digest covers the immutable message body and its frozen attribution; it never covers the
    /// owner-assigned sequence, which is a framework receipt.
    pub fn digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(self.id.as_bytes());
        hasher.update([0]);
        hasher.update(self.source_id.as_bytes());
        hasher.update([0]);
        hasher.update(self.payload.format().as_bytes());
        hasher.update([0]);
        hasher.update(self.payload.content().as_bytes());
        for content in &self.context {
            hasher.update([0]);
            hasher.update(serde_json::to_vec(content).unwrap_or_default());
        }
        format!("sha256:{}", hex::encode(hasher.finalize()))
    }
}

/// Minimal resident identity of a message the owner already consumed.
///
/// The body and its context stay in the durable history; this record is the only thing the live
/// owner keeps so a repeated delivery of the same stable message identity can still be answered
/// idempotently after the inbox entry left the resident queue. A repeat is only a no-op when it
/// matches the stored content digest; the same identity carrying a different body is an identity
/// conflict instead of a second delivery.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageIdentity {
    /// Content digest of the originally accepted message body.
    pub digest: String,
    pub id: String,
    /// Original admission sequence, returned as the repeat receipt.
    pub sequence: u64,
}

impl MessageIdentity {
    /// Projects one consumed inbox record into its minimal durable identity.
    pub fn from_record(record: &InboxRecord) -> Self {
        Self {
            digest: record.message.digest(),
            id: record.message.id.clone(),
            sequence: record.sequence,
        }
    }
}

const MESSAGE_RECEIPT_FORMAT: &str = "pl.core.message-receipt";

/// Reads one explicit in-flight delivery receipt from its caller-owned Current extension.
/// Absence does not consult history or the bounded consumed-message ledger.
pub fn message_receipt(
    state: &ThreadSnapshot,
    extension_id: &str,
    message: &ThreadMessage,
) -> Result<Option<MessageIdentity>, ThreadError> {
    if extension_id.is_empty() {
        return Err(ThreadError::InvalidIdentity);
    }
    let Some(record) = state.extensions.get(extension_id) else {
        return Ok(None);
    };
    if record.payload.format() != MESSAGE_RECEIPT_FORMAT || record.payload.version() != 1 {
        return Err(ThreadError::InvalidIdentity);
    }
    let receipt: MessageIdentity =
        serde_json::from_str(record.payload.content()).map_err(|_| ThreadError::InvalidIdentity)?;
    if receipt.id != message.id || receipt.digest != message.digest() || receipt.sequence == 0 {
        return Err(ThreadError::InvalidIdentity);
    }
    Ok(Some(receipt))
}

/// Allocates the next durable message sequence for one Thread.
///
/// The value is the highest of the resident pending tail, the consumption watermark, the bounded
/// consumed-identity ledger and the checkpointed [`ThreadSnapshot::inbox_sequence`]. Only the last
/// one survives consumption pruning, so a message admitted after every earlier message was consumed
/// continues the sequence instead of restarting it. A legacy checkpoint that predates the durable
/// watermark still gets a safe answer because the resident tail and the watermark are considered too.
pub(super) fn next_sequence(state: &ThreadSnapshot) -> Result<u64, ThreadError> {
    state
        .inbox
        .last()
        .map_or(0, |record| record.sequence)
        .max(state.consumed_messages)
        .max(
            state
                .consumed_message_identities
                .last()
                .map_or(0, |identity| identity.sequence),
        )
        .max(state.inbox_sequence)
        .checked_add(1)
        .ok_or(ThreadError::RevisionExhausted)
}

/// Appends one accepted message under the next admission sequence and advances the Thread's
/// monotonic admission watermark to it.
pub(super) fn admit_message(
    state: &mut ThreadSnapshot,
    message: ThreadMessage,
) -> Result<u64, ThreadError> {
    let sequence = next_sequence(state)?;
    // `next_sequence` already places the record past the resident tail under an unused identity,
    // so the shared version appends one handle instead of copying the pending prefix.
    assert!(
        state
            .inbox
            .insert_shared(Arc::new(InboxRecord { sequence, message })),
        "the next admission sequence must extend the resident inbox"
    );
    state.inbox_sequence = sequence;
    Ok(sequence)
}

/// Select the unconsumed sequence prefix and suppress ticks superseded by a terminal
/// result already in that prefix. The caller decides when to commit the watermark.
pub(super) fn pending_delivery(
    state: &ThreadSnapshot,
    through: Option<u64>,
) -> impl Iterator<Item = (&InboxRecord, bool)> {
    let pending = || {
        state
            .inbox
            .iter_after(state.consumed_messages)
            .take_while(move |record| through.is_none_or(|through| record.sequence <= through))
    };
    let terminal_sources: std::collections::BTreeSet<_> = pending()
        .filter(|record| record.is_task_completion())
        .map(|record| record.message.source_id.as_str())
        .collect();
    pending().map(move |record| {
        (
            record,
            !(record.is_program_tick()
                && terminal_sources.contains(record.message.source_id.as_str())),
        )
    })
}

pub(super) fn has_pending_wake(state: &ThreadSnapshot) -> bool {
    state.wake_messages_through > state.consumed_messages
}

#[derive(Debug)]
pub(in crate::thread) enum MessageWake {
    None,
    ActiveTurnOnly,
    Resume(input::InputDriverOptions),
}

impl Owner {
    pub(super) fn receive_message_with_extensions(
        &mut self,
        message: ThreadMessage,
        mutations: Vec<extensions::ExtensionMutation>,
    ) -> Result<u64, ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        if message.id.is_empty()
            || message.source_id.is_empty()
            || (self.driver_mode.is_external()
                && (message.id.len() > 512 || message.source_id.len() > 512))
        {
            return Err(ThreadError::InvalidIdentity);
        }
        if message.payload.format() == input::CONTINUATION_PAYLOAD_FORMAT {
            return Err(ThreadError::InvalidControlInput);
        }
        let previous = self.accepted_message_receipt(&message)?;
        let mut candidate = self.state.clone();
        extensions::stage_extensions(&mut candidate, mutations)?;
        let sequence = match previous {
            Some(sequence) => sequence,
            None => admit_message(&mut candidate, message)?,
        };
        self.state = candidate;
        self.publish()?;
        Ok(sequence)
    }

    /// Resolves an already accepted message identity to its original admission receipt.
    ///
    /// A message's stable identity is its `id`; its frozen body is the stored content digest. The
    /// resident queue answers the identities still waiting for model context, and the bounded
    /// consumed-identity ledger answers the ones whose body already left the queue. A repeat of an
    /// accepted identity with the same body is therefore a no-op receipt, while the same identity
    /// carrying a different body is an identity conflict and never a second message. `None` means
    /// this owner never accepted the identity, so the caller admits it normally.
    ///
    /// Callers that must not treat a repeat as new work resolve this before any admission check,
    /// so a repeat is never refused because the owner is closing, is waiting for an interaction or
    /// is under storage pressure, and never disturbs the work that is currently running.
    pub(super) fn accepted_message_receipt(
        &self,
        message: &ThreadMessage,
    ) -> Result<Option<u64>, ThreadError> {
        if let Some(record) = self.state.inbox.get_by_id(message.id.as_str()) {
            return if record.message == *message {
                Ok(Some(record.sequence))
            } else {
                Err(ThreadError::InvalidIdentity)
            };
        }
        // A consumed message left the resident queue, so its identity ledger answers a repeated
        // delivery: the same digest is an idempotent replay of an already-consumed message, while
        // the same identity carrying a different body stays an identity conflict and is never
        // accepted (or delivered) twice.
        if let Some(identity) = self
            .state
            .consumed_message_identities
            .iter()
            .find(|identity| identity.id == message.id)
        {
            return if identity.digest == message.digest() {
                Ok(Some(identity.sequence))
            } else {
                Err(ThreadError::InvalidIdentity)
            };
        }
        Ok(None)
    }

    pub(super) fn receive_message(
        &mut self,
        message: ThreadMessage,
        wake: MessageWake,
        receipt_extension_id: Option<&str>,
    ) -> Result<u64, ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        if message.id.is_empty()
            || message.source_id.is_empty()
            || (self.driver_mode.is_external()
                && (message.id.len() > 512 || message.source_id.len() > 512))
        {
            return Err(ThreadError::InvalidIdentity);
        }
        // The control format belongs to typed framework control only. A parent message is opaque
        // content, so it must not claim that format: the reserved encoding stays a fact about the
        // typed control input instead of becoming an ambiguous payload shape in history.
        if message.payload.format() == input::CONTINUATION_PAYLOAD_FORMAT {
            return Err(ThreadError::InvalidControlInput);
        }
        let previous = self.accepted_message_receipt(&message)?;
        let sequence = previous.map_or_else(|| next_sequence(&self.state), Ok)?;
        if let Some(id) = receipt_extension_id {
            let receipt = MessageIdentity {
                id: message.id.clone(),
                digest: message.digest(),
                sequence,
            };
            let payload = OpaquePayload::new(
                MESSAGE_RECEIPT_FORMAT,
                1,
                serde_json::to_string(&receipt).map_err(|_| ThreadError::InvalidIdentity)?,
            )
            .map_err(|_| ThreadError::InvalidIdentity)?;
            let mut candidate = self.state.clone();
            extensions::stage_extensions(
                &mut candidate,
                vec![extensions::ExtensionMutation::Put {
                    id: id.into(),
                    expected_revision: None,
                    payload,
                }],
            )?;
            self.state = candidate;
        }
        if let Some(sequence) = previous {
            self.request_message_wakeup(sequence, wake);
            self.publish()?;
            return Ok(sequence);
        }
        // The commit that admits the message is also the commit that will carry its claim and the
        // durable watermark that claim owes, so all three facts are fixed together.
        let sequence = admit_message(&mut self.state, message)?;
        self.request_message_wakeup(sequence, wake);
        self.publish()?;
        Ok(sequence)
    }

    fn request_message_wakeup(&mut self, sequence: u64, wake: MessageWake) {
        if sequence <= self.state.consumed_messages {
            return;
        }
        match wake {
            MessageWake::None => {}
            MessageWake::ActiveTurnOnly => {
                if self.active.is_some() {
                    self.state.wake_messages_through =
                        self.state.wake_messages_through.max(sequence);
                }
            }
            MessageWake::Resume(options) => {
                self.state.wake_messages_through = self.state.wake_messages_through.max(sequence);
                self.driver.wake(options);
            }
        }
    }

    pub(super) fn wake_accepted_message(
        &mut self,
        id: &str,
        sequence: u64,
        wake: MessageWake,
    ) -> Result<bool, ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        if sequence <= self.state.consumed_messages {
            return Ok(false);
        }
        if self
            .state
            .inbox
            .get_by_sequence(sequence)
            .is_none_or(|record| record.message.id != id)
        {
            return Err(ThreadError::InvalidIdentity);
        }
        self.request_message_wakeup(sequence, wake);
        self.publish()?;
        self.publish_snapshot();
        Ok(true)
    }

    pub(super) fn message_context(&self, turn_id: &str) -> (Vec<ContextRecord>, u64) {
        let held_through = self
            .turn_admission_held()
            .then_some(self.turn_admission_inbox_through);
        let mut watermark = self.state.consumed_messages;
        let records = pending_delivery(&self.state, held_through)
            .filter_map(|(record, deliver)| {
                watermark = record.sequence;
                if !deliver {
                    return None;
                }
                Some(ContextRecord {
                    id: format!("inbox:{}", record.sequence),
                    turn_id: Some(turn_id.to_owned()),
                    source: ContextSource::AgentMessage {
                        source_id: record.message.source_id.clone(),
                        purpose: record.message.kind,
                    },
                    content: record.message.context.clone(),
                    tool_data: Default::default(),
                    tool_calls: Vec::new(),
                })
            })
            .collect();
        (records, watermark)
    }
}

#[cfg(test)]
mod records_tests {
    use super::*;

    fn message(id: &str) -> ThreadMessage {
        ThreadMessage {
            id: id.to_owned(),
            source_id: "host".into(),
            kind: crate::context::AgentMessageKind::Report,
            payload: OpaquePayload::text("body"),
            context: Vec::new(),
        }
    }

    fn record(sequence: u64, id: &str) -> InboxRecord {
        InboxRecord {
            sequence,
            message: message(id),
        }
    }

    fn sequences(records: &InboxRecords) -> Vec<u64> {
        records.iter().map(|record| record.sequence).collect()
    }

    fn counted_bytes(records: &InboxRecords) -> u64 {
        records.iter().fold(0_u64, |bytes, record| {
            bytes.saturating_add(record_bytes(record))
        })
    }

    #[test]
    fn append_keeps_sequence_order_for_small_medium_and_large_backlogs() {
        for count in [1_u64, 50, 1000] {
            let mut records = InboxRecords::default();
            assert!(records.is_empty());
            assert_eq!(records.len(), 0);
            for sequence in 1..=count {
                let id = format!("message-{sequence}");
                assert!(records.insert(record(sequence, &id)));
                assert_eq!(records.len(), sequence as usize);
            }
            assert_eq!(sequences(&records), (1..=count).collect::<Vec<_>>());
            assert_eq!(records.first().map(|record| record.sequence), Some(1));
            assert_eq!(records.last().map(|record| record.sequence), Some(count));
            assert_eq!(records.to_vec().len(), count as usize);
            assert!(!records.is_empty());
        }
    }

    #[test]
    fn sequence_and_identity_lookups_resolve_resident_records() {
        let mut records = InboxRecords::default();
        for sequence in [4_u64, 5, 9] {
            assert!(records.insert(record(sequence, &format!("message-{sequence}"))));
        }
        assert_eq!(
            records
                .get_by_sequence(5)
                .map(|record| record.message.id.as_str()),
            Some("message-5")
        );
        assert_eq!(
            records.get_by_id("message-9").map(|record| record.sequence),
            Some(9)
        );
        let by_sequence = records.get_by_sequence(9).expect("the tail is resident");
        let by_id = records
            .get_by_id("message-9")
            .expect("the identity is indexed");
        assert!(std::ptr::eq(by_sequence, by_id));
        assert!(records.get_by_sequence(6).is_none());
        assert!(records.get_by_id("message-6").is_none());
        assert!(records.get_by_sequence(0).is_none());
    }

    #[test]
    fn ranges_select_sequences_after_and_through_the_watermark() {
        let mut records = InboxRecords::default();
        for sequence in 1..=5 {
            assert!(records.insert(record(sequence, &format!("message-{sequence}"))));
        }
        let after: Vec<u64> = records.iter_after(2).map(|r| r.sequence).collect();
        assert_eq!(after, [3, 4, 5]);
        let through: Vec<u64> = records.iter_through(3).map(|r| r.sequence).collect();
        assert_eq!(through, [1, 2, 3]);
        assert_eq!(records.iter_after(5).count(), 0);
        assert_eq!(records.iter_after(0).count(), 5);
        assert_eq!(records.iter_through(0).count(), 0);
        assert_eq!(records.iter_through(9).count(), 5);
    }

    #[test]
    fn remove_through_takes_only_the_consumed_prefix() {
        let mut records = InboxRecords::default();
        for sequence in 1..=5 {
            assert!(records.insert(record(sequence, &format!("message-{sequence}"))));
        }
        let all_bytes = records.logical_pending_bytes();
        assert!(records.remove_through(0).is_empty());
        assert_eq!(records.len(), 5);
        assert_eq!(records.logical_pending_bytes(), all_bytes);
        let removed: Vec<u64> = records
            .remove_through(2)
            .iter()
            .map(|record| record.sequence)
            .collect();
        assert_eq!(removed, [1, 2]);
        assert_eq!(sequences(&records), [3, 4, 5]);
        assert!(records.get_by_sequence(1).is_none());
        assert!(records.get_by_id("message-1").is_none());
        assert_eq!(
            records.get_by_id("message-3").map(|record| record.sequence),
            Some(3)
        );
        assert_eq!(records.first().map(|record| record.sequence), Some(3));
        let rest: Vec<u64> = records
            .remove_through(9)
            .iter()
            .map(|record| record.sequence)
            .collect();
        assert_eq!(rest, [3, 4, 5]);
        assert!(records.is_empty());
        assert_eq!(records.logical_pending_bytes(), 0);
        assert!(records.remove_through(9).is_empty());
        assert_eq!(records, InboxRecords::default());
    }

    #[test]
    fn clone_versions_keep_their_old_records_and_share_the_same_handles() {
        let mut records = InboxRecords::default();
        for sequence in 1..=3 {
            assert!(records.insert(record(sequence, &format!("message-{sequence}"))));
        }
        let previous = records.clone();
        assert!(records.insert(record(4, "message-4")));
        assert_eq!(previous.len(), 3);
        assert_eq!(sequences(&previous), [1, 2, 3]);
        assert!(previous.get_by_id("message-4").is_none());
        assert!(previous.get_by_sequence(4).is_none());
        assert_eq!(sequences(&records), [1, 2, 3, 4]);
        assert_eq!(
            records.last().map(|record| record.message.id.as_str()),
            Some("message-4")
        );
        let retained = previous
            .iter_shared()
            .find(|record| record.sequence == 2)
            .expect("the previous version keeps its records");
        let extended = records
            .iter_shared()
            .find(|record| record.sequence == 2)
            .expect("the new version keeps the shared prefix");
        assert!(
            Arc::ptr_eq(&retained, &extended),
            "both versions share one record allocation"
        );
        let borrowed = records
            .get_by_sequence(2)
            .expect("the shared record is still resident");
        let oldest = previous
            .get_by_id("message-2")
            .expect("the clone answers its own identity");
        assert!(std::ptr::eq(borrowed, oldest));
        assert!(std::ptr::eq(borrowed, Arc::as_ref(&retained)));
        assert_eq!(retained.message, message("message-2"));
    }

    #[test]
    fn dropping_every_version_releases_the_shared_storage() {
        let mut records = InboxRecords::default();
        assert!(records.insert(record(1, "message-1")));
        let retained = records.clone();
        let replaced_root = Arc::downgrade(&records.0);
        assert!(records.insert(record(2, "message-2")));
        assert_eq!(retained.len(), 1);
        assert!(
            replaced_root.upgrade().is_some(),
            "the retained clone still owns the replaced version"
        );
        drop(retained);
        assert!(
            replaced_root.upgrade().is_none(),
            "no version pins the replaced storage once its last holder drops"
        );
        let current_root = Arc::downgrade(&records.0);
        drop(records);
        assert!(
            current_root.upgrade().is_none(),
            "the last version releases its storage"
        );
    }

    #[test]
    fn duplicate_identity_and_out_of_order_sequence_are_rejected_without_change() {
        let mut records = InboxRecords::default();
        for sequence in [1_u64, 3] {
            assert!(records.insert(record(sequence, &format!("message-{sequence}"))));
        }
        let before = records.clone();
        let before_bytes = records.logical_pending_bytes();
        assert!(
            !records.insert(record(4, "message-1")),
            "a reused message identity is refused even past the tail"
        );
        assert!(
            !records.insert(record(3, "message-9")),
            "a sequence equal to the tail is refused"
        );
        assert!(
            !records.insert(record(2, "message-2")),
            "an older sequence is refused"
        );
        assert_eq!(records, before);
        assert_eq!(sequences(&records), [1, 3]);
        assert_eq!(records.logical_pending_bytes(), before_bytes);
        assert!(records.get_by_sequence(2).is_none());
        assert!(records.get_by_id("message-9").is_none());
        assert!(records.insert(record(4, "message-4")));
        assert_eq!(sequences(&records), [1, 3, 4]);
    }

    #[test]
    fn wire_format_matches_the_retained_record_array() {
        let mut records = InboxRecords::default();
        for sequence in 1..=3 {
            assert!(records.insert(record(sequence, &format!("message-{sequence}"))));
        }
        let wire = serde_json::to_vec(&records).expect("an inbox version serializes");
        assert_eq!(
            wire,
            serde_json::to_vec(&records.to_vec()).expect("the record array serializes")
        );
        let loaded: InboxRecords =
            serde_json::from_slice(&wire).expect("the persisted array restores a version");
        assert_eq!(loaded, records);
        assert_eq!(
            loaded.logical_pending_bytes(),
            records.logical_pending_bytes()
        );
        assert_eq!(
            loaded.get_by_id("message-2").map(|record| record.sequence),
            Some(2)
        );
        assert_eq!(sequences(&loaded), [1, 2, 3]);
        let empty: InboxRecords =
            serde_json::from_slice(b"[]").expect("an empty array restores an empty version");
        assert_eq!(empty, InboxRecords::default());
        assert_eq!(empty.logical_pending_bytes(), 0);
    }

    #[test]
    fn deserializing_rejects_duplicate_identities_and_unsorted_sequences() {
        let duplicate_identity =
            serde_json::to_vec(&vec![record(1, "message-1"), record(2, "message-1")])
                .expect("the invalid array serializes");
        assert!(
            serde_json::from_slice::<InboxRecords>(&duplicate_identity).is_err(),
            "a repeated message identity is refused"
        );
        let descending = serde_json::to_vec(&vec![record(2, "message-2"), record(1, "message-1")])
            .expect("the invalid array serializes");
        assert!(
            serde_json::from_slice::<InboxRecords>(&descending).is_err(),
            "a descending sequence is refused"
        );
        let repeated_sequence =
            serde_json::to_vec(&vec![record(1, "message-1"), record(1, "message-2")])
                .expect("the invalid array serializes");
        assert!(
            serde_json::from_slice::<InboxRecords>(&repeated_sequence).is_err(),
            "a repeated sequence is refused"
        );
        let valid = serde_json::to_vec(&vec![record(1, "message-1"), record(2, "message-2")])
            .expect("the valid array serializes");
        assert!(serde_json::from_slice::<InboxRecords>(&valid).is_ok());
    }

    #[test]
    fn try_map_records_rebuilds_indexes_and_leaves_the_original_on_error() {
        let mut records = InboxRecords::default();
        for sequence in 1..=3 {
            assert!(records.insert(record(sequence, &format!("message-{sequence}"))));
        }
        let migrated: Result<InboxRecords, ()> = records.try_map_records(|record| {
            Ok(Some(Arc::new(InboxRecord {
                sequence: record.sequence,
                message: ThreadMessage {
                    payload: OpaquePayload::text(format!("migrated-{}", record.sequence)),
                    ..record.message.clone()
                },
            })))
        });
        let migrated = migrated.expect("a faithful mapping migrates the whole version");
        assert_eq!(sequences(&migrated), [1, 2, 3]);
        let mapped = migrated
            .get_by_id("message-2")
            .expect("the mapped identity stays indexed");
        assert_eq!(mapped.message.payload.content(), "migrated-2");
        assert_eq!(mapped.sequence, 2);
        assert_eq!(migrated.logical_pending_bytes(), counted_bytes(&migrated));
        let filtered: Result<InboxRecords, ()> = records
            .try_map_records(|record| Ok((record.sequence != 2).then(|| Arc::clone(record))));
        let filtered = filtered.expect("dropping a record keeps the rest");
        assert_eq!(sequences(&filtered), [1, 3]);
        assert!(filtered.get_by_sequence(2).is_none());
        assert!(filtered.get_by_id("message-2").is_none());
        assert_eq!(filtered.logical_pending_bytes(), counted_bytes(&filtered));
        let unchanged = records.clone();
        let failure: Result<InboxRecords, &'static str> = records.try_map_records(|record| {
            if record.sequence == 2 {
                return Err("unsupported legacy body");
            }
            Ok(Some(Arc::clone(record)))
        });
        assert_eq!(failure, Err("unsupported legacy body"));
        assert_eq!(records, unchanged);
        assert_eq!(sequences(&records), [1, 2, 3]);
        assert_eq!(
            records
                .get_by_sequence(2)
                .map(|record| record.message.payload.content()),
            Some("body")
        );
        assert_eq!(records.logical_pending_bytes(), counted_bytes(&records));
    }

    #[test]
    fn logical_pending_bytes_follow_insert_and_remove() {
        let mut records = InboxRecords::default();
        assert_eq!(records.logical_pending_bytes(), 0);
        let first = record(1, "message-1");
        let first_bytes = record_bytes(&first);
        assert!(first_bytes > 0);
        assert!(records.insert(first));
        assert_eq!(records.logical_pending_bytes(), first_bytes);
        let second = record(2, "message-2");
        let second_bytes = record_bytes(&second);
        assert!(records.insert(second));
        assert_eq!(
            records.logical_pending_bytes(),
            first_bytes.saturating_add(second_bytes)
        );
        assert!(!records.insert(record(1, "message-1")));
        assert_eq!(
            records.logical_pending_bytes(),
            first_bytes.saturating_add(second_bytes)
        );
        assert_eq!(records.remove_through(1).len(), 1);
        assert_eq!(records.logical_pending_bytes(), second_bytes);
        assert_eq!(records.remove_through(2).len(), 1);
        assert_eq!(records.logical_pending_bytes(), 0);
        let with_context = InboxRecord {
            sequence: 7,
            message: ThreadMessage {
                context: vec![ContextContent::Text {
                    text: "cited".into(),
                }],
                ..message("message-7")
            },
        };
        assert_eq!(
            record_bytes(&with_context),
            record_bytes(&record(7, "message-7"))
                .saturating_add(5)
                .saturating_add(len_bytes(std::mem::size_of::<ContextContent>()))
        );
    }
}
