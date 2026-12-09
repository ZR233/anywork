//! Durable opaque messages and owner-assigned consumption watermarks.
use super::*;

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
    let mut inbox = state.inbox.to_vec();
    inbox.push(InboxRecord { sequence, message });
    state.inbox = inbox.into();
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
            .iter()
            .filter(move |record| record.sequence > state.consumed_messages)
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
        self.publish_snapshot();
        // A reliable Inbox fact is published, so the delivery frontier moves.
        self.bump_delivery();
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
        if let Some(record) = self
            .state
            .inbox
            .iter()
            .find(|record| record.message.id == message.id)
        {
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
            self.publish_snapshot();
            return Ok(sequence);
        }
        // The commit that admits the message is also the commit that will carry its claim and the
        // durable watermark that claim owes, so all three facts are fixed together.
        let sequence = admit_message(&mut self.state, message)?;
        self.request_message_wakeup(sequence, wake);
        self.publish()?;
        self.publish_snapshot();
        // A reliable Inbox fact is published, so the delivery frontier moves.
        self.bump_delivery();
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
        if !self
            .state
            .inbox
            .iter()
            .any(|record| record.sequence == sequence && record.message.id == id)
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
