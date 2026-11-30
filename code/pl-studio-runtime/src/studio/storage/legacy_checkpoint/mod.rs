//! Direct restart state for one Thread owner.
#![allow(dead_code)]

mod usage;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Context;
use pl_agent_tool::{ToolData, ToolResult};
use pl_core::context::{ContextContent, ContextRecord, ContextSnapshot, OpaquePayload};
use pl_core::thread::extensions::ExtensionMutation;
use pl_core::thread::inbox::InboxRecord;
use pl_core::thread::input::InputRecord;
use pl_core::thread::interactions::{InteractionRecord, InteractionResponse, InteractionState};
use pl_core::thread::permissions::PermissionRecord;
use pl_core::thread::{
    AttemptOutcome, RequestAttempt, RuntimeFact, ThreadError, ThreadSnapshot, ToolDelivery,
};
use pl_core::tool::{ToolControl, ToolOutput};
use serde_json::Value;

use super::saved_tools::{SavedToolDeclaration, upgrade_catalog};
use super::tool_result_upgrade::{LEGACY_PAYLOAD_FIELD, MODEL_ATTACHMENT_FORMAT};

/// Bodies larger than this leave the checkpoint file and are named by a blob reference instead.
///
/// The threshold is checkpoint-owner policy, not a context limit. Hosts that store external
/// checkpoint bodies can use this threshold; Studio stores current context records incrementally
/// in its session database and only reads external bodies at the legacy migration boundary.
pub const CHECKPOINT_BODY_THRESHOLD_BYTES: usize = 64 * 1024;

/// A versioned, integrity-checked reference to one body the session blob store owns.
///
/// The reference carries the content address of the exact bytes and their length, so a loader
/// either restores the original body or fails closed; it never substitutes truncated or replaced
/// content. Physical paths stay with the blob store, which derives them from this digest, so the
/// reference stays valid when a session directory is relocated.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointBodyReference {
    /// Reference-format version; a loader rejects any version it does not implement.
    pub reference_version: u32,
    /// Content address of the exact bytes: `sha256:<64 hex digits>`.
    pub digest: String,
    /// Exact length of the referenced bytes.
    pub byte_len: u64,
}

impl CheckpointBodyReference {
    /// Reference format written by this build.
    pub const VERSION: u32 = 1;

    /// Builds the reference for one body from the exact bytes being externalized.
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            reference_version: Self::VERSION,
            digest: pl_core::context::content_hash(bytes),
            byte_len: bytes.len() as u64,
        }
    }

    /// Returns the content address a loader reads the body by.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Returns the exact length the loader must observe.
    pub fn byte_len(&self) -> u64 {
        self.byte_len
    }

    pub(crate) fn path_in(
        &self,
        session: &std::path::Path,
    ) -> Result<std::path::PathBuf, CheckpointBodyError> {
        self.validate()?;
        let hex = &self.digest["sha256:".len()..];
        Ok(session.join("blobs/checkpoint").join(&hex[..2]).join(hex))
    }

    /// Validates the reference metadata without reading the blob.
    ///
    /// # Errors
    /// Rejects an unimplemented reference version or a missing content address.
    pub fn validate(&self) -> Result<(), CheckpointBodyError> {
        if self.reference_version != Self::VERSION {
            return Err(CheckpointBodyError::UnsupportedReferenceVersion(
                self.reference_version,
            ));
        }
        let Some(hex) = self.digest.strip_prefix("sha256:") else {
            return Err(CheckpointBodyError::InvalidReference);
        };
        if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(CheckpointBodyError::InvalidReference);
        }
        if self.byte_len == 0 {
            return Err(CheckpointBodyError::InvalidReference);
        }
        Ok(())
    }

    /// Verifies the exact bytes a loader read for this reference.
    ///
    /// # Errors
    /// Rejects replaced or truncated bytes, and malformed reference metadata.
    pub fn verify(&self, bytes: &[u8]) -> Result<(), CheckpointBodyError> {
        self.validate()?;
        if bytes.len() as u64 != self.byte_len
            || pl_core::context::content_hash(bytes) != self.digest
        {
            return Err(CheckpointBodyError::ContentMismatch);
        }
        Ok(())
    }
}

/// Which saved slot an externalized body came from, and therefore how it is restored.
///
/// The slot, not the digest, is the body's identity: two slots may legitimately hold the same
/// bytes, and a loader must refill each of them from the reference the manifest names for it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(
    rename_all = "camelCase",
    tag = "kind",
    rename_all_fields = "camelCase"
)]
pub enum CheckpointBodySlot {
    /// One [`ContextContent`] of a current-context record.
    ContextContent {
        record_id: String,
        content_index: usize,
    },
    /// The arguments of one framework tool call in a current-context record.
    ///
    /// The call identity stays framework-owned, but its arguments are producer content and can be as
    /// large as any other body.
    ContextToolCall {
        record_id: String,
        call_index: usize,
    },
    ContextToolData {
        record_id: String,
    },
    /// The producer payload of one unconsumed input.
    InputPayload {
        ordinal: u64,
    },
    /// One content item of one unconsumed input.
    InputContent {
        ordinal: u64,
        content_index: usize,
    },
    /// The producer payload of one unconsumed inbox message.
    InboxPayload {
        sequence: u64,
    },
    /// One content item of one unconsumed inbox message.
    InboxContent {
        sequence: u64,
        content_index: usize,
    },
    /// The producer payload of one pending interaction request.
    InteractionRequest {
        id: String,
    },
    /// The producer payload of one resolved interaction response.
    InteractionResponsePayload {
        id: String,
    },
    /// One content item of one resolved interaction response.
    InteractionResponseContent {
        id: String,
        content_index: usize,
    },
    /// One proposed application record carried by an interaction resolution.
    InteractionMutationPayload {
        id: String,
        mutation_index: usize,
    },
    /// The pending approval prompt of one live tool call.
    PermissionPayload {
        id: String,
    },
    /// The exact host decision material of one live permission record.
    PermissionResponse {
        id: String,
    },
    /// The pre-v7 opaque producer payload of a pending delivery, only restored during upgrade.
    DeliveryPayload {
        call_id: String,
    },
    DeliveryData {
        call_id: String,
    },
    DeliveryDetails {
        call_id: String,
    },
    /// A model-visible projection item of a pending tool delivery result.
    DeliveryOutputContext {
        call_id: String,
        content_index: usize,
    },
    /// A model-visible projection item a pending tool delivery still has to deliver.
    DeliveryDeliveredContext {
        call_id: String,
        content_index: usize,
    },
    /// The interaction request of a pending tool delivery that awaits its host answer.
    DeliveryInteraction {
        call_id: String,
    },
    /// The payload of one current application record.
    ExtensionPayload {
        id: String,
    },
    /// One content item of the current facts of a stable host source.
    RuntimeFactContent {
        source_id: String,
        content_index: usize,
    },
    /// The producer declaration of one discovered tool.
    ToolDeclaration {
        tool_index: usize,
    },
    /// The Thread's current private context.
    PrivateContext,
}

/// Original content kind of an externalized body, so the loader restores the same variant.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(
    rename_all = "camelCase",
    tag = "kind",
    rename_all_fields = "camelCase"
)]
pub enum CheckpointBodyKind {
    /// A [`ContextContent::Text`] body.
    Text,
    /// An opaque body, with the producer-owned format and version it was frozen with.
    Opaque {
        format: String,
        version: u32,
    },
    Media {
        format: String,
        version: u32,
    },
    Json,
}

fn upgrade_manifest_media(entries: &mut [CheckpointExternalBody]) {
    for entry in entries {
        if matches!(
            entry.slot,
            CheckpointBodySlot::ContextContent { .. }
                | CheckpointBodySlot::InputContent { .. }
                | CheckpointBodySlot::InboxContent { .. }
                | CheckpointBodySlot::InteractionResponseContent { .. }
                | CheckpointBodySlot::DeliveryOutputContext { .. }
                | CheckpointBodySlot::DeliveryDeliveredContext { .. }
                | CheckpointBodySlot::RuntimeFactContent { .. }
        ) && let CheckpointBodyKind::Opaque { format, version } = &entry.body
            && format == MODEL_ATTACHMENT_FORMAT
        {
            entry.body = CheckpointBodyKind::Media {
                format: format.clone(),
                version: *version,
            };
        }
    }
}

/// One body the checkpoint no longer inlines, and the slot it must be restored into.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointExternalBody {
    pub slot: CheckpointBodySlot,
    pub body: CheckpointBodyKind,
    pub reference: CheckpointBodyReference,
}

/// A saved declaration can be decoded only after its producer's exact bytes are available.
/// Leave unrelated manifest entries (including schema 1/2 attempt slots) to their own loaders.
pub(crate) async fn restore_tool_bodies(
    root: &mut Value,
    session: &std::path::Path,
) -> anyhow::Result<()> {
    let Some(manifest) = root.get_mut("externalBodies") else {
        return Ok(());
    };
    let entries = manifest
        .as_array_mut()
        .context("invalid checkpoint body manifest")?;
    let mut declarations = Vec::new();
    for entry in std::mem::take(entries) {
        if entry.pointer("/slot/kind").and_then(Value::as_str) == Some("toolDeclaration") {
            declarations.push(serde_json::from_value::<CheckpointExternalBody>(entry)?);
        } else {
            entries.push(entry);
        }
    }
    for entry in declarations {
        let CheckpointBodySlot::ToolDeclaration { tool_index } = entry.slot else {
            return Err(CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)).into());
        };
        let slot = root
            .pointer_mut("/state/discoveredTools")
            .and_then(|tools| tools.get_mut(tool_index))
            .and_then(|tool| tool.get_mut("declaration"))
            .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
        let placeholder: OpaquePayload = serde_json::from_value(slot.take())?;
        let path = entry.reference.path_in(session)?;
        let bytes = tokio::fs::read(&path)
            .await
            .with_context(|| format!("read saved tool body {}", path.display()))?;
        entry.reference.verify(&bytes)?;
        *slot = serde_json::to_value(restore_payload(
            &entry.body,
            &bytes,
            &placeholder,
            &entry.slot,
        )?)?;
    }
    Ok(())
}

/// One body a publisher must make durable before it may write a checkpoint that names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedCheckpointBody {
    pub entry: CheckpointExternalBody,
    pub bytes: Vec<u8>,
}

/// An externalized body could not be produced or restored exactly.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckpointBodyError {
    #[error("checkpoint body reference version {0} is not supported")]
    UnsupportedReferenceVersion(u32),
    #[error("checkpoint body reference needs a SHA-256 digest and a nonzero length")]
    InvalidReference,
    #[error("checkpoint body bytes differ from their recorded digest or length")]
    ContentMismatch,
    #[error("checkpoint body {0} is not pending in this checkpoint")]
    UnknownReference(String),
    #[error("checkpoint body slot does not match the saved state: {0}")]
    SlotMismatch(String),
    #[error("checkpoint body cannot be restored as its recorded content kind")]
    InvalidBody,
}

/// A schema-1/2 checkpoint envelope could not be converted to the current resident form.
#[derive(Debug, thiserror::Error)]
pub enum CheckpointLegacyError {
    #[error("legacy attempt body references an absent attempt")]
    InvalidAttemptSlot,
    #[error("checkpoint schema {0} is not a convertible legacy version")]
    UnsupportedVersion(u32),
    #[error("legacy checkpoint still names external bodies; materialize them before converting")]
    ExternalBodiesPending,
    #[error("invalid legacy checkpoint encoding: {0}")]
    Encoding(#[from] serde_json::Error),
    #[error("invalid pre-ToolResult checkpoint: {0}")]
    ToolResult(#[source] anyhow::Error),
    #[error("invalid saved checkpoint tool declaration: {0}")]
    ToolDeclaration(#[source] anyhow::Error),
}

/// One body a schema-1/2 checkpoint externalized from a resident attempt.
///
/// Schema 3 no longer keeps an attempt's frozen request snapshot, but a legacy manifest still names
/// the exact slots those bodies used. The slot — including its `attempt_index` — is decoded here
/// before anything is dropped, so the old layout is reified with its original indices instead of
/// being filtered positionally and losing which attempt a body belonged to.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(
    rename_all = "camelCase",
    tag = "kind",
    rename_all_fields = "camelCase"
)]
#[allow(clippy::enum_variant_names)]
pub enum LegacyCheckpointBodySlot {
    /// The provider request metadata of one resident attempt.
    AttemptMetadata { attempt_index: usize },
    /// The frozen tool projection of one resident attempt.
    AttemptToolProjection { attempt_index: usize },
    /// The producer declaration of one tool offered to one resident attempt.
    AttemptToolDeclaration {
        attempt_index: usize,
        tool_index: usize,
    },
    /// One content item of one resident attempt's frozen model input.
    AttemptInputContent {
        attempt_index: usize,
        record_id: String,
        content_index: usize,
    },
    /// One tool call argument of one resident attempt's frozen model input.
    AttemptInputToolCall {
        attempt_index: usize,
        record_id: String,
        call_index: usize,
    },
    /// One content item of one resident attempt's produced step.
    AttemptOutputContent {
        attempt_index: usize,
        content_index: usize,
    },
    /// One tool call argument of one resident attempt's produced step.
    AttemptOutputToolCall {
        attempt_index: usize,
        call_index: usize,
    },
    /// The private context proposed by one resident attempt.
    AttemptOutputPrivateContext { attempt_index: usize },
    /// The provider-owned failure details of one resident attempt's error outcome.
    AttemptErrorDetails { attempt_index: usize },
    /// The diagnostic source-chain text of one resident attempt's error outcome.
    AttemptErrorSource { attempt_index: usize },
}

impl LegacyCheckpointBodySlot {
    /// Index of the resident attempt this externalized body belonged to.
    pub fn attempt_index(&self) -> usize {
        match self {
            Self::AttemptMetadata { attempt_index }
            | Self::AttemptToolProjection { attempt_index }
            | Self::AttemptToolDeclaration { attempt_index, .. }
            | Self::AttemptInputContent { attempt_index, .. }
            | Self::AttemptInputToolCall { attempt_index, .. }
            | Self::AttemptOutputContent { attempt_index, .. }
            | Self::AttemptOutputToolCall { attempt_index, .. }
            | Self::AttemptOutputPrivateContext { attempt_index }
            | Self::AttemptErrorDetails { attempt_index }
            | Self::AttemptErrorSource { attempt_index } => *attempt_index,
        }
    }
}

/// One externalized body a schema-1/2 checkpoint named for a resident attempt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyCheckpointExternalBody {
    pub slot: LegacyCheckpointBodySlot,
    pub body: CheckpointBodyKind,
    pub reference: CheckpointBodyReference,
}

/// One resident attempt exactly as schema-1/2 checkpoints stored it: identity, frozen input, tool
/// plan and complete outcome.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyRequestAttempt {
    #[serde(default)]
    pub request_metadata: Option<OpaquePayload>,
    #[serde(default)]
    pub usage_binding: Option<pl_core::model::ModelUsageBinding>,
    #[serde(default)]
    pub tool_projection: Option<OpaquePayload>,
    pub turn_id: String,
    pub attempt_id: String,
    #[serde(default)]
    pub retry_of: Option<String>,
    pub input: ContextSnapshot,
    tools: Arc<[SavedToolDeclaration]>,
    pub outcome: AttemptOutcome,
    #[serde(default)]
    pub input_estimate: Option<pl_core::model::TokenEstimate>,
}

impl LegacyRequestAttempt {
    /// Reduces a complete legacy attempt to its lightweight resident form.
    ///
    /// Only identity, the frozen `input_revision`, the status derived from the outcome and the
    /// observed usage survive: the frozen request snapshot is the matching effect batch's copy, so
    /// it is intentionally dropped here.
    fn into_current(self) -> RequestAttempt {
        RequestAttempt::from_outcome_summary(
            self.turn_id,
            self.attempt_id,
            self.retry_of,
            self.input.revision,
            &self.outcome,
        )
    }
}

/// A schema-1/2 checkpoint reified in its original layout.
///
/// Decoding keeps the legacy attempt list and the attempt-slot manifest intact: an attempt body is
/// never dropped by position, so the exact slot-to-body mapping the old checkpoint stored is
/// preserved before anything is converted. A blob-owning caller materializes every body the live
/// context still needs through [`Self::pending_body`]/[`Self::materialize_body`] and then converts
/// with [`Self::into_current`]. An attempt's frozen request snapshot no longer has a resident slot,
/// so it is dropped together with its manifest entry; the conversion still refuses a manifest that
/// names a current-context body nobody materialized, so the live context can never lose its text.
#[derive(Debug, Clone)]
pub struct LegacyThreadCheckpoint {
    checkpoint: ThreadCheckpoint,
    attempts: Vec<LegacyRequestAttempt>,
    attempt_bodies: Vec<LegacyCheckpointExternalBody>,
}

impl LegacyThreadCheckpoint {
    /// Reifies one schema-1/2 JSON envelope without converting it.
    ///
    /// # Errors
    /// Rejects a non-legacy schema version and malformed JSON.
    pub fn decode_value(mut root: Value) -> Result<Self, CheckpointLegacyError> {
        let schema: u32 = serde_json::from_value(root["schemaVersion"].clone())?;
        if !ThreadCheckpoint::is_legacy_schema(schema) {
            return Err(CheckpointLegacyError::UnsupportedVersion(schema));
        }
        if let Some(tools) = root.pointer_mut("/state/discoveredTools") {
            upgrade_catalog(tools).map_err(CheckpointLegacyError::ToolDeclaration)?;
        }
        if schema < 6 {
            usage::upgrade(&mut root)?;
        }
        super::tool_result_upgrade::upgrade_state(&mut root)
            .map_err(CheckpointLegacyError::ToolResult)?;
        if schema >= 3 {
            // Schemas 3 and 4 already use the lightweight resident attempt shape, so their only
            // conversion is the current envelope: a version-4 checkpoint simply has no continuation,
            // execution, purpose or durable requirement yet, and every missing field keeps its
            // default instead of being reconstructed into a fact that never existed.
            let mut checkpoint: ThreadCheckpoint = serde_json::from_value(root)?;
            upgrade_manifest_media(&mut checkpoint.external_bodies);
            return Ok(Self {
                checkpoint,
                attempts: Vec::new(),
                attempt_bodies: Vec::new(),
            });
        }
        let mut attempts = Vec::new();
        let mut attempt_bodies = Vec::new();
        if let Some(object) = root.as_object_mut() {
            // Split the manifest by decoding each entry's slot into the legacy attempt vocabulary.
            // An entry that is not one of those slots is left untouched and parsed as a current
            // slot by the inner checkpoint, so a current-context body is never mistaken for a
            // droppable attempt body.
            let mut current_entries = Vec::new();
            if let Some(serde_json::Value::Array(entries)) = object.remove("externalBodies") {
                for entry in entries {
                    match serde_json::from_value::<LegacyCheckpointExternalBody>(entry.clone()) {
                        Ok(attempt_entry) => attempt_bodies.push(attempt_entry),
                        Err(_) => current_entries.push(entry),
                    }
                }
            }
            if !current_entries.is_empty() {
                object.insert(
                    "externalBodies".to_owned(),
                    serde_json::Value::Array(current_entries),
                );
            }
            if let Some(serde_json::Value::Object(state)) = object.get_mut("state") {
                let raw = state
                    .remove("attempts")
                    .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
                state.insert("attempts".to_owned(), serde_json::Value::Array(Vec::new()));
                attempts = serde_json::from_value(raw)?;
            }
        }
        if attempt_bodies
            .iter()
            .any(|entry: &LegacyCheckpointExternalBody| {
                entry.slot.attempt_index() >= attempts.len()
            })
        {
            return Err(CheckpointLegacyError::InvalidAttemptSlot);
        }
        let mut checkpoint: ThreadCheckpoint = serde_json::from_value(root)?;
        upgrade_manifest_media(&mut checkpoint.external_bodies);
        Ok(Self {
            checkpoint,
            attempts,
            attempt_bodies,
        })
    }

    /// Whether every current-context body the legacy checkpoint named has been materialized.
    pub fn is_materialized(&self) -> bool {
        self.checkpoint.is_materialized()
    }

    /// The first current-context body still pending materialization, in manifest order.
    pub fn pending_body(&self) -> Option<&CheckpointExternalBody> {
        self.checkpoint.pending_body()
    }

    /// Restores one current-context body from the exact bytes its owner read.
    ///
    /// # Errors
    /// Fails closed exactly like [`ThreadCheckpoint::materialize_body`].
    pub fn materialize_body(
        &mut self,
        reference: &CheckpointBodyReference,
        bytes: &[u8],
    ) -> Result<(), CheckpointBodyError> {
        self.checkpoint.materialize_body(reference, bytes)
    }

    /// Frozen request snapshots the conversion drops, so a caller can inspect what a legacy
    /// checkpoint carried beyond its current context.
    pub fn dropped_attempt_bodies(&self) -> &[LegacyCheckpointExternalBody] {
        &self.attempt_bodies
    }

    /// Converts the reified legacy checkpoint into the current resident form.
    ///
    /// # Errors
    /// Rejects a still-pending current-context body: converting would drop body text the live
    /// context still needs. Attempt bodies are dropped without error because the committed effect
    /// batch is their authoritative copy.
    pub fn into_current(self) -> Result<ThreadCheckpoint, CheckpointLegacyError> {
        let Self {
            mut checkpoint,
            attempts,
            attempt_bodies: _,
        } = self;
        if !checkpoint.external_bodies.is_empty() {
            return Err(CheckpointLegacyError::ExternalBodiesPending);
        }
        if checkpoint.schema_version >= 4 {
            // Schema 4 already records typed context sources and usage provenance. Adding the
            // schema-5 execution/continuation defaults must not erase or re-infer those facts.
            checkpoint.schema_version = ThreadCheckpoint::SCHEMA_VERSION;
            return Ok(checkpoint);
        }
        // The legacy envelope already stored `liveCalls`; attempt identity is rebuilt from the
        // attempts it carried so a retry can never re-admit an already-observed identity.
        for attempt in &attempts {
            checkpoint
                .state
                .attempt_ids
                .insert(attempt.attempt_id.clone(), attempt.turn_id.clone());
            if let AttemptOutcome::Committed(output) = &attempt.outcome {
                for call in output.tool_calls.iter() {
                    checkpoint
                        .state
                        .live_calls
                        .insert(call.call_id.clone(), attempt.turn_id.clone());
                }
            }
        }
        if checkpoint.schema_version < 3 {
            checkpoint.state.attempts = attempts
                .into_iter()
                .map(LegacyRequestAttempt::into_current)
                .collect::<Vec<_>>()
                .into();
        }
        checkpoint.schema_version = ThreadCheckpoint::SCHEMA_VERSION;
        checkpoint.state.last_attempt_usage_origin = None;
        let sources = checkpoint
            .state
            .runtime_facts
            .iter()
            .map(|fact| fact.source_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        for record in std::sync::Arc::make_mut(&mut checkpoint.state.context.records) {
            if let pl_core::context::ContextSource::Runtime { source_id } = &record.source
                && record.id.starts_with("inbox:")
            {
                record.source = pl_core::context::ContextSource::AgentMessage {
                    source_id: source_id.clone(),
                    purpose: pl_core::context::AgentMessageKind::Unclassified,
                };
            }
            if let pl_core::context::ContextSource::Runtime { source_id } = &record.source
                && record.id.starts_with("runtime:")
                && sources.contains(source_id.as_str())
            {
                record.source = pl_core::context::ContextSource::RuntimeFact {
                    source_id: source_id.clone(),
                };
            }
        }
        Ok(checkpoint)
    }
}

/// Versioned current-state checkpoint. History is referenced only by its durable fence.
///
/// The restart form carries the facts needed to resume current logical execution and nothing else:
/// its state is pruned of finished attempts/turns, delivered results, replaced context versions,
/// completed interactions and exported effect deltas, all of which stay reachable through the
/// durable history that `history_fence` points at. [`Self::capture_transfer`] is the same envelope
/// paired with one committed effect, keeping that commit's own facts so a writer can project the
/// effect; it must be reduced with [`Self::pruned`] before it is published.
///
/// A checkpoint is a bounded logical state, not a second copy of every body: [`Self::pruned`] is
/// externalized before publication, so only small bodies stay inline in the file. The manifest
/// below is the only place an externalized body is named, and the live owner keeps the complete
/// state in memory throughout.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadCheckpoint {
    pub schema_version: u32,
    pub thread_id: String,
    pub state_revision: u64,
    pub history_fence: u64,
    pub saved_at: i64,
    /// Bodies that left `state` for the session blob store, in externalization order.
    ///
    /// The current schema only names bodies that still have a resident slot. A schema-1 checkpoint
    /// written before externalization existed has no such field and keeps every body inline; a
    /// schema-2 checkpoint could still name an attempt's frozen input or produced step. Both old
    /// versions are converted one-way through [`ThreadCheckpoint::decode_legacy`]. A blob-owning
    /// caller materializes the current-context bodies first through [`LegacyThreadCheckpoint`]; a
    /// manifest that still names one is refused rather than silently dropping the body text, while
    /// an attempt body is dropped because the committed effect batch is its authoritative copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_bodies: Vec<CheckpointExternalBody>,
    pub state: ThreadSnapshot,
}

impl ThreadCheckpoint {
    /// Current checkpoint schema. Schema 6 groups usage totals and preserves typed diagnostics.
    /// Schema 5 adds the continuation point, the preparing execution
    /// identity, the input purpose and the durable watermark a claimed continuation owes; schema 4
    /// added typed host facts, message purpose and usage provenance. The lightweight resident attempt
    /// shape introduced by schema 3 still excludes the frozen input context and the complete attempt
    /// outcome, because the matching historical effect batch is their only durable copy.
    pub const SCHEMA_VERSION: u32 = 7;

    /// Schema versions this build no longer interprets in its normal path, but can still convert
    /// through [`Self::decode_legacy`].
    ///
    /// Schema 1 inlines every body; schema 2 may name external bodies instead of inlining them and
    /// schema 1/2 also inline attempt bodies that later schemas keep only in the effect batch.
    pub const LEGACY_SCHEMA_VERSIONS: [u32; 6] = [1, 2, 3, 4, 5, 6];

    /// Whether this build interprets `schema_version` without loss.
    pub fn supports_schema(schema_version: u32) -> bool {
        schema_version == Self::SCHEMA_VERSION
    }

    /// Whether this build can still convert `schema_version` through the explicit legacy path.
    pub fn is_legacy_schema(schema_version: u32) -> bool {
        Self::LEGACY_SCHEMA_VERSIONS.contains(&schema_version)
    }

    /// Converts a schema-1/2 checkpoint envelope into the current schema-4 resident form.
    ///
    /// The conversion is one-way and explicit: the normal reader ([`Self::supports_schema`]) rejects
    /// the old versions so it can never mistake an unread layout for the current one. The caller is
    /// the owning storage, which must have already materialized every body it still needs: a legacy
    /// checkpoint whose `externalBodies` still names a *current-context* body is refused here rather
    /// than silently dropping the slot-to-body mapping, because the exact bytes belong to a blob
    /// store this crate does not own. A blob-owning caller materializes first through
    /// [`LegacyThreadCheckpoint`] and then converts. The complete frozen request snapshots a legacy
    /// checkpoint carried are dropped on purpose — the committed effect batch is their authoritative
    /// copy and schema 3 no longer has a resident slot for them.
    ///
    /// # Errors
    /// Rejects a non-legacy version, a non-empty current-context manifest, and malformed JSON.
    pub fn decode_legacy(envelope: &str) -> Result<Self, CheckpointLegacyError> {
        LegacyThreadCheckpoint::decode_value(serde_json::from_str(envelope)?)?.into_current()
    }

    /// Schema 24 stores the checkpoint head and separately hashed context records. Its old v6
    /// head may also reference legacy blobs, so keep the version until those slots are filled.
    pub(crate) fn decode_history_upgrade(
        mut root: Value,
    ) -> Result<(Self, bool), CheckpointLegacyError> {
        let schema: u32 = serde_json::from_value(root["schemaVersion"].clone())?;
        match schema {
            Self::SCHEMA_VERSION => {
                // The TOML importer can already have written a fully prepared v7 head in SQLite.
                if let Some(tools) = root.pointer_mut("/state/discoveredTools")
                    && tools.as_array().is_some_and(|tools| {
                        tools.iter().any(|tool| tool.get("declaration").is_some())
                    })
                {
                    upgrade_catalog(tools).map_err(CheckpointLegacyError::ToolDeclaration)?;
                }
                Ok((serde_json::from_value(root)?, false))
            }
            6 => Ok((LegacyThreadCheckpoint::decode_value(root)?.checkpoint, true)),
            _ => Ok((
                LegacyThreadCheckpoint::decode_value(root)?.into_current()?,
                true,
            )),
        }
    }

    /// Captures the restart DTO: current facts only, with history referenced by its fence.
    ///
    /// This is the current recovery DTO, so it is the pruned form of
    /// [`Self::capture_transfer`].
    ///
    /// # Errors
    /// Refuses pruning if its changed interaction/permission cut cannot allocate a revision.
    pub fn capture(
        thread_id: String,
        history_fence: u64,
        state: ThreadSnapshot,
    ) -> Result<Self, ThreadError> {
        Self::capture_transfer(thread_id, history_fence, state).pruned()
    }

    /// Captures the state paired with one committed effect for its history and call writers.
    ///
    /// Unlike the restart DTO this keeps the facts the matching effect still references — a
    /// just-consumed input, a just-finished Turn or attempt, a just-delivered result — so a writer
    /// projects the effect from the state that commit produced instead of reading back a pruned
    /// checkpoint. Only the current commit's facts are retained, so the write queue stays bounded.
    /// Callers persist [`Self::pruned`] in their atomic checkpoint transaction.
    pub fn capture_transfer(
        thread_id: String,
        history_fence: u64,
        mut state: ThreadSnapshot,
    ) -> Self {
        state.clear_ephemeral();
        Self {
            schema_version: Self::SCHEMA_VERSION,
            state_revision: state.commit_sequence,
            thread_id,
            history_fence,
            saved_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs().min(i64::MAX as u64) as i64),
            external_bodies: Vec::new(),
            state,
        }
    }

    /// Returns the restart DTO: terminal facts and exported history dropped.
    ///
    /// # Errors
    /// Returns [`ThreadError::RevisionExhausted`] before pruning if the changed resource cut
    /// cannot allocate its revision. The original checkpoint remains intact.
    pub fn pruned(&self) -> Result<Self, ThreadError> {
        let mut pruned = self.clone();
        pruned.state.retain_live_facts()?;
        pruned.state.clear_ephemeral();
        Ok(pruned)
    }

    /// The first body reference that still has to be materialized, in manifest order.
    ///
    /// A loader resolves references one at a time so it can read each blob, verify it and refill
    /// the slot before it ever hands the checkpoint to an owner.
    pub fn pending_body(&self) -> Option<&CheckpointExternalBody> {
        self.external_bodies.first()
    }

    /// Whether every referenced body has been materialized back into `state`.
    pub fn is_materialized(&self) -> bool {
        self.external_bodies.is_empty()
    }

    /// Replaces oversized bodies with versioned blob references and returns the exact bytes the
    /// publisher must make durable before it may write a checkpoint that names them.
    ///
    /// Externalizes current-context content and
    /// tool-call arguments, pending inputs and inbox messages, pending or resolved interactions and
    /// the mutations they propose, live permission prompts and decisions, undelivered tool results,
    /// runtime facts, application records and the current private context. Typed declarations stay inline. A
    /// resident attempt keeps only its identity, `input_revision`, status and usage, so it names no
    /// body at all: an attempt's frozen input, tool plan and produced step are the matching
    /// historical effect batch's copy.
    ///
    /// This is a pure transformation: the receiver keeps its complete bodies, so the live owner and
    /// the next model request are unaffected. Only bodies above `threshold` leave the file; a small
    /// checkpoint stays inline and readable, and a body is never copied into a second field — it is
    /// named once, by [`Self::external_bodies`].
    pub fn externalize_bodies(&self, threshold: usize) -> (Self, Vec<ExtractedCheckpointBody>) {
        let mut extracted = Vec::new();
        let mut externalized = self.clone();
        externalized.schema_version = Self::SCHEMA_VERSION;

        let records = externalize_records(
            &externalized.state.context.records,
            threshold,
            &mut extracted,
        );
        externalized.state.context.records = records.into();

        let deliveries = externalized
            .state
            .deliveries
            .iter()
            .map(|delivery| externalize_delivery(delivery, threshold, &mut extracted))
            .collect::<Vec<_>>();
        externalized.state.deliveries = deliveries.into();

        let facts = externalized
            .state
            .runtime_facts
            .iter()
            .map(|fact| externalize_fact(fact, threshold, &mut extracted))
            .collect::<Vec<_>>();
        externalized.state.runtime_facts = facts.into();

        for (id, record) in externalized.state.extensions.iter_mut() {
            record.payload = externalize_payload(
                &record.payload,
                CheckpointBodySlot::ExtensionPayload { id: id.clone() },
                threshold,
                &mut extracted,
            );
        }

        let inputs = externalized
            .state
            .inputs
            .iter()
            .map(|record| externalize_input(record, threshold, &mut extracted))
            .collect::<Vec<_>>();
        externalized.state.inputs = inputs.into();

        let inbox = externalized
            .state
            .inbox
            .iter()
            .map(|record| externalize_inbox(record, threshold, &mut extracted))
            .collect::<Vec<_>>();
        externalized.state.inbox = inbox.into();

        let interactions = externalized
            .state
            .interactions
            .iter()
            .map(|(id, record)| {
                (
                    id.clone(),
                    externalize_interaction(id, record, threshold, &mut extracted),
                )
            })
            .collect::<BTreeMap<_, _>>();
        externalized.state.interactions = interactions;

        let permissions = externalized
            .state
            .permissions
            .iter()
            .map(|(id, record)| {
                (
                    id.clone(),
                    externalize_permission(id, record, threshold, &mut extracted),
                )
            })
            .collect::<BTreeMap<_, _>>();
        externalized.state.permissions = permissions;

        if let Some(payload) = externalized.state.private_context.take() {
            externalized.state.private_context = Some(externalize_payload(
                &payload,
                CheckpointBodySlot::PrivateContext,
                threshold,
                &mut extracted,
            ));
        }

        // References the receiver already carried stay pending: the slots they cover are already
        // placeholders, so nothing is extracted twice and re-externalizing never drops a reference.
        let mut manifest = self.external_bodies.clone();
        manifest.extend(extracted.iter().map(|body| body.entry.clone()));
        externalized.external_bodies = manifest;
        (externalized, extracted)
    }

    /// Restores one referenced body from the exact bytes its owner read for `reference`.
    ///
    /// # Errors
    /// Fails closed when the bytes do not match the recorded digest and length, when the reference
    /// is not pending, or when the saved slot does not hold the placeholder the manifest implies.
    /// The entry is removed only after the slot was refilled, so a retry after a transient read
    /// failure still sees the same pending work.
    pub fn materialize_body(
        &mut self,
        reference: &CheckpointBodyReference,
        bytes: &[u8],
    ) -> Result<(), CheckpointBodyError> {
        reference.verify(bytes)?;
        let position = self
            .external_bodies
            .iter()
            .position(|entry| entry.reference == *reference)
            .ok_or_else(|| CheckpointBodyError::UnknownReference(reference.digest.clone()))?;
        let entry = self.external_bodies[position].clone();
        self.restore_body(&entry, bytes)?;
        self.external_bodies.remove(position);
        Ok(())
    }

    /// Refills the exact slot one manifest entry names.
    fn restore_body(
        &mut self,
        entry: &CheckpointExternalBody,
        bytes: &[u8],
    ) -> Result<(), CheckpointBodyError> {
        match &entry.slot {
            CheckpointBodySlot::ContextContent {
                record_id,
                content_index,
            } => {
                let mut records = self
                    .state
                    .context
                    .records
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>();
                let record = records
                    .iter_mut()
                    .find(|record| &record.id == record_id)
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(record_id.clone()))?;
                let slot = record
                    .content
                    .get_mut(*content_index)
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(record_id.clone()))?;
                if !content_is_placeholder(slot, &entry.body) {
                    return Err(CheckpointBodyError::SlotMismatch(record_id.clone()));
                }
                *slot = content_from_body(&entry.body, bytes)?;
                self.state.context.records = records.into();
                Ok(())
            }
            CheckpointBodySlot::ContextToolCall {
                record_id,
                call_index,
            } => self.restore_record_call(record_id, *call_index, entry, bytes),
            CheckpointBodySlot::ContextToolData { record_id } => {
                let record = Arc::make_mut(&mut self.state.context.records)
                    .iter_mut()
                    .find(|record| &record.id == record_id)
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(record_id.clone()))?;
                if !record.tool_data.is_absent()
                    || !matches!(
                        record.source,
                        pl_core::context::ContextSource::ToolResult { .. }
                    )
                {
                    return Err(CheckpointBodyError::SlotMismatch(record_id.clone()));
                }
                record.tool_data = ToolData::Value(json_from_body(&entry.body, bytes)?);
                Ok(())
            }
            CheckpointBodySlot::InputPayload { ordinal }
            | CheckpointBodySlot::InputContent { ordinal, .. } => {
                self.restore_input(*ordinal, entry, bytes)
            }
            CheckpointBodySlot::InboxPayload { sequence }
            | CheckpointBodySlot::InboxContent { sequence, .. } => {
                self.restore_inbox(*sequence, entry, bytes)
            }
            CheckpointBodySlot::InteractionRequest { id }
            | CheckpointBodySlot::InteractionResponsePayload { id }
            | CheckpointBodySlot::InteractionResponseContent { id, .. }
            | CheckpointBodySlot::InteractionMutationPayload { id, .. } => {
                self.restore_interaction(id, entry, bytes)
            }
            CheckpointBodySlot::PermissionPayload { id }
            | CheckpointBodySlot::PermissionResponse { id } => {
                self.restore_permission(id, entry, bytes)
            }
            CheckpointBodySlot::ToolDeclaration { .. } => {
                Err(CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))
            }
            CheckpointBodySlot::DeliveryPayload { call_id } => {
                let body = DeliveryBody::LegacyPayload(payload_from_body(&entry.body, bytes)?);
                self.apply_delivery_body(call_id, &entry.body, body)
            }
            CheckpointBodySlot::DeliveryData { call_id } => {
                let body = DeliveryBody::Data(json_from_body(&entry.body, bytes)?);
                self.apply_delivery_body(call_id, &entry.body, body)
            }
            CheckpointBodySlot::DeliveryDetails { call_id } => {
                let body = DeliveryBody::Details(json_from_body(&entry.body, bytes)?);
                self.apply_delivery_body(call_id, &entry.body, body)
            }
            CheckpointBodySlot::DeliveryOutputContext {
                call_id,
                content_index,
            } => self.apply_delivery_body(
                call_id,
                &entry.body,
                DeliveryBody::OutputContext {
                    content_index: *content_index,
                    content: content_from_body(&entry.body, bytes)?,
                },
            ),
            CheckpointBodySlot::DeliveryDeliveredContext {
                call_id,
                content_index,
            } => self.apply_delivery_body(
                call_id,
                &entry.body,
                DeliveryBody::DeliveredContext {
                    content_index: *content_index,
                    content: content_from_body(&entry.body, bytes)?,
                },
            ),
            CheckpointBodySlot::DeliveryInteraction { call_id } => {
                let body = DeliveryBody::Interaction(payload_from_body(&entry.body, bytes)?);
                self.apply_delivery_body(call_id, &entry.body, body)
            }
            CheckpointBodySlot::ExtensionPayload { id } => {
                let record = self
                    .state
                    .extensions
                    .get_mut(id)
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(id.clone()))?;
                if !record.payload.content().is_empty()
                    || !opaque_matches_kind(&record.payload, &entry.body)
                {
                    return Err(CheckpointBodyError::SlotMismatch(id.clone()));
                }
                record.payload = payload_from_body(&entry.body, bytes)?;
                Ok(())
            }
            CheckpointBodySlot::RuntimeFactContent {
                source_id,
                content_index,
            } => {
                let mut facts = self.state.runtime_facts.iter().cloned().collect::<Vec<_>>();
                let fact = facts
                    .iter_mut()
                    .find(|fact| &fact.source_id == source_id)
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(source_id.clone()))?;
                let slot = fact
                    .content
                    .get_mut(*content_index)
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(source_id.clone()))?;
                if !content_is_placeholder(slot, &entry.body) {
                    return Err(CheckpointBodyError::SlotMismatch(source_id.clone()));
                }
                *slot = content_from_body(&entry.body, bytes)?;
                self.state.runtime_facts = facts.into();
                Ok(())
            }
            CheckpointBodySlot::PrivateContext => {
                let Some(payload) = self.state.private_context.as_ref() else {
                    return Err(CheckpointBodyError::SlotMismatch(
                        "privateContext".to_owned(),
                    ));
                };
                if !payload.content().is_empty() || !opaque_matches_kind(payload, &entry.body) {
                    return Err(CheckpointBodyError::SlotMismatch(
                        "privateContext".to_owned(),
                    ));
                }
                let restored = payload_from_body(&entry.body, bytes)?;
                self.state.private_context = Some(restored);
                Ok(())
            }
        }
    }

    /// Refills a validated delivery slot and preserves the independent framework control.
    fn apply_delivery_body(
        &mut self,
        call_id: &str,
        kind: &CheckpointBodyKind,
        body: DeliveryBody,
    ) -> Result<(), CheckpointBodyError> {
        let mismatch = || CheckpointBodyError::SlotMismatch(call_id.to_owned());
        let delivery = Arc::make_mut(&mut self.state.deliveries)
            .iter_mut()
            .find(|delivery| delivery.call_id == call_id)
            .ok_or_else(mismatch)?;
        let output = &delivery.output;
        let mut data = output.result().tool_data().clone();
        let mut details = output.details().cloned();
        let mut context = output.content().to_vec();
        let mut interaction = output.interaction().cloned();
        match body {
            DeliveryBody::LegacyPayload(payload) => {
                let placeholder: OpaquePayload = details
                    .as_ref()
                    .and_then(|details| details.get(LEGACY_PAYLOAD_FIELD))
                    .cloned()
                    .and_then(|value| serde_json::from_value(value).ok())
                    .ok_or(CheckpointBodyError::InvalidBody)?;
                if self.schema_version >= Self::SCHEMA_VERSION
                    || !opaque_is_placeholder(&placeholder, kind)
                {
                    return Err(mismatch());
                }
                details = Some(
                    super::tool_result_upgrade::legacy_details(&delivery.tool_id, payload)
                        .map_err(|_| CheckpointBodyError::InvalidBody)?,
                );
            }
            DeliveryBody::Data(value) => {
                if !data.is_absent() {
                    return Err(mismatch());
                }
                data = ToolData::Value(value);
            }
            DeliveryBody::Details(value) => {
                if details.is_some() {
                    return Err(mismatch());
                }
                details = Some(value);
            }
            DeliveryBody::OutputContext {
                content_index,
                content,
            } => {
                let slot = context.get_mut(content_index).ok_or_else(mismatch)?;
                if !content_is_placeholder(slot, kind) {
                    return Err(mismatch());
                }
                *slot = content;
            }
            DeliveryBody::DeliveredContext {
                content_index,
                content,
            } => {
                let slot = delivery
                    .delivered_context
                    .get_mut(content_index)
                    .ok_or_else(mismatch)?;
                if !content_is_placeholder(slot, kind) {
                    return Err(mismatch());
                }
                *slot = content;
                return Ok(());
            }
            DeliveryBody::Interaction(payload) => {
                let placeholder = interaction.as_ref().ok_or_else(mismatch)?;
                if !opaque_is_placeholder(placeholder, kind) {
                    return Err(mismatch());
                }
                interaction = Some(payload);
            }
        }
        delivery.output = rebuild_tool_output(data, context, details, interaction, output)?;
        Ok(())
    }

    /// Refills one argument body of a tool call in the current context.
    fn restore_record_call(
        &mut self,
        record_id: &str,
        call_index: usize,
        entry: &CheckpointExternalBody,
        bytes: &[u8],
    ) -> Result<(), CheckpointBodyError> {
        let mut records = self
            .state
            .context
            .records
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        let record = records
            .iter_mut()
            .find(|record| record.id == record_id)
            .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
        let call = record
            .tool_calls
            .get_mut(call_index)
            .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
        let restored = restore_payload(&entry.body, bytes, &call.arguments, &entry.slot)?;
        call.arguments = restored;
        self.state.context.records = records.into();
        Ok(())
    }

    /// Refills one body of the unconsumed input with `ordinal`.
    fn restore_input(
        &mut self,
        ordinal: u64,
        entry: &CheckpointExternalBody,
        bytes: &[u8],
    ) -> Result<(), CheckpointBodyError> {
        let mut inputs = self.state.inputs.iter().cloned().collect::<Vec<_>>();
        let input = inputs
            .iter_mut()
            .find(|record| record.ordinal == ordinal)
            .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
        match &entry.slot {
            CheckpointBodySlot::InputPayload { .. } => {
                let restored =
                    restore_payload(&entry.body, bytes, &input.input.payload, &entry.slot)?;
                input.input.payload = restored;
            }
            CheckpointBodySlot::InputContent { content_index, .. } => {
                let slot =
                    input.input.context.get_mut(*content_index).ok_or_else(|| {
                        CheckpointBodyError::SlotMismatch(slot_label(&entry.slot))
                    })?;
                let restored = restore_content(&entry.body, bytes, slot, &entry.slot)?;
                *slot = restored;
            }
            // This helper is dispatched only for its own slot family.
            _ => return Err(CheckpointBodyError::SlotMismatch(slot_label(&entry.slot))),
        }
        self.state.inputs = inputs.into();
        Ok(())
    }

    /// Refills one body of the unconsumed inbox message with `sequence`.
    fn restore_inbox(
        &mut self,
        sequence: u64,
        entry: &CheckpointExternalBody,
        bytes: &[u8],
    ) -> Result<(), CheckpointBodyError> {
        let mut inbox = self.state.inbox.iter().cloned().collect::<Vec<_>>();
        let record = inbox
            .iter_mut()
            .find(|record| record.sequence == sequence)
            .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
        match &entry.slot {
            CheckpointBodySlot::InboxPayload { .. } => {
                let restored =
                    restore_payload(&entry.body, bytes, &record.message.payload, &entry.slot)?;
                record.message.payload = restored;
            }
            CheckpointBodySlot::InboxContent { content_index, .. } => {
                let slot = record
                    .message
                    .context
                    .get_mut(*content_index)
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
                let restored = restore_content(&entry.body, bytes, slot, &entry.slot)?;
                *slot = restored;
            }
            _ => return Err(CheckpointBodyError::SlotMismatch(slot_label(&entry.slot))),
        }
        self.state.inbox = inbox.into();
        Ok(())
    }

    /// Refills one body of the interaction with `id`.
    fn restore_interaction(
        &mut self,
        id: &str,
        entry: &CheckpointExternalBody,
        bytes: &[u8],
    ) -> Result<(), CheckpointBodyError> {
        let record = self
            .state
            .interactions
            .get_mut(id)
            .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
        match &entry.slot {
            CheckpointBodySlot::InteractionRequest { .. } => {
                let restored =
                    restore_payload(&entry.body, bytes, &record.request.payload, &entry.slot)?;
                record.request.payload = restored;
            }
            CheckpointBodySlot::InteractionMutationPayload { mutation_index, .. } => {
                let mutation = record
                    .extension_mutations
                    .get_mut(*mutation_index)
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
                let ExtensionMutation::Put { payload, .. } = mutation else {
                    return Err(CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)));
                };
                let restored = restore_payload(&entry.body, bytes, payload, &entry.slot)?;
                *payload = restored;
            }
            CheckpointBodySlot::InteractionResponsePayload { .. } => {
                let InteractionState::Resolved(response) = &mut record.state else {
                    return Err(CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)));
                };
                let restored = restore_payload(&entry.body, bytes, &response.payload, &entry.slot)?;
                response.payload = restored;
            }
            CheckpointBodySlot::InteractionResponseContent { content_index, .. } => {
                let InteractionState::Resolved(response) = &mut record.state else {
                    return Err(CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)));
                };
                let slot = response
                    .context
                    .get_mut(*content_index)
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
                let restored = restore_content(&entry.body, bytes, slot, &entry.slot)?;
                *slot = restored;
            }
            _ => return Err(CheckpointBodyError::SlotMismatch(slot_label(&entry.slot))),
        }
        Ok(())
    }

    /// Refills one body of the live permission record with `id`.
    fn restore_permission(
        &mut self,
        id: &str,
        entry: &CheckpointExternalBody,
        bytes: &[u8],
    ) -> Result<(), CheckpointBodyError> {
        let record = self
            .state
            .permissions
            .get_mut(id)
            .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
        match &entry.slot {
            CheckpointBodySlot::PermissionPayload { .. } => {
                let restored = restore_payload(&entry.body, bytes, &record.payload, &entry.slot)?;
                record.payload = restored;
            }
            CheckpointBodySlot::PermissionResponse { .. } => {
                let response = record
                    .response
                    .as_mut()
                    .ok_or_else(|| CheckpointBodyError::SlotMismatch(slot_label(&entry.slot)))?;
                let restored = restore_payload(&entry.body, bytes, response, &entry.slot)?;
                *response = restored;
            }
            _ => return Err(CheckpointBodyError::SlotMismatch(slot_label(&entry.slot))),
        }
        Ok(())
    }
}

/// Replaces the oversized bodies of one record list with references.
fn externalize_records(
    records: &[ContextRecord],
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> Vec<ContextRecord> {
    records
        .iter()
        .map(|record| externalize_record(record, threshold, extracted))
        .collect()
}

/// Replaces one record's oversized content and tool-call arguments with placeholders.
fn externalize_record(
    record: &ContextRecord,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> ContextRecord {
    let mut externalized = record.clone();
    let mut content = Vec::with_capacity(record.content.len());
    for (content_index, item) in record.content.iter().enumerate() {
        let slot = CheckpointBodySlot::ContextContent {
            record_id: record.id.clone(),
            content_index,
        };
        content.push(externalize_content(item, slot, threshold, extracted));
    }
    let mut calls = Vec::with_capacity(record.tool_calls.len());
    for (call_index, call) in record.tool_calls.iter().enumerate() {
        let slot = CheckpointBodySlot::ContextToolCall {
            record_id: record.id.clone(),
            call_index,
        };
        let mut rebuilt = call.clone();
        rebuilt.arguments = externalize_payload(&call.arguments, slot, threshold, extracted);
        calls.push(rebuilt);
    }
    externalized.content = content;
    externalized.tool_calls = calls;
    if let ToolData::Value(value) = &record.tool_data
        && externalize_json(
            value,
            CheckpointBodySlot::ContextToolData {
                record_id: record.id.clone(),
            },
            threshold,
            extracted,
        )
    {
        externalized.tool_data = ToolData::Absent;
    }
    externalized
}

/// Replaces one current runtime fact's oversized content with references.
fn externalize_fact(
    fact: &RuntimeFact,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> RuntimeFact {
    let mut externalized = fact.clone();
    let content = externalized
        .content
        .iter()
        .enumerate()
        .map(|(content_index, content)| {
            externalize_content(
                content,
                CheckpointBodySlot::RuntimeFactContent {
                    source_id: fact.source_id.clone(),
                    content_index,
                },
                threshold,
                extracted,
            )
        })
        .collect::<Vec<_>>();
    externalized.content = content;
    externalized
}

/// Replaces one unconsumed input's oversized bodies with references.
fn externalize_input(
    record: &InputRecord,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> InputRecord {
    let mut externalized = record.clone();
    let ordinal = record.ordinal;
    externalized.input.payload = externalize_payload(
        &record.input.payload,
        CheckpointBodySlot::InputPayload { ordinal },
        threshold,
        extracted,
    );
    let mut context = Vec::with_capacity(record.input.context.len());
    for (content_index, item) in record.input.context.iter().enumerate() {
        context.push(externalize_content(
            item,
            CheckpointBodySlot::InputContent {
                ordinal,
                content_index,
            },
            threshold,
            extracted,
        ));
    }
    externalized.input.context = context;
    externalized
}

/// Replaces one unconsumed inbox message's oversized bodies with references.
fn externalize_inbox(
    record: &InboxRecord,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> InboxRecord {
    let mut externalized = record.clone();
    let sequence = record.sequence;
    externalized.message.payload = externalize_payload(
        &record.message.payload,
        CheckpointBodySlot::InboxPayload { sequence },
        threshold,
        extracted,
    );
    let mut context = Vec::with_capacity(record.message.context.len());
    for (content_index, item) in record.message.context.iter().enumerate() {
        context.push(externalize_content(
            item,
            CheckpointBodySlot::InboxContent {
                sequence,
                content_index,
            },
            threshold,
            extracted,
        ));
    }
    externalized.message.context = context;
    externalized
}

/// Replaces one interaction's oversized request, response and mutation bodies with references.
fn externalize_interaction(
    id: &str,
    record: &InteractionRecord,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> InteractionRecord {
    let mut externalized = record.clone();
    externalized.request.payload = externalize_payload(
        &record.request.payload,
        CheckpointBodySlot::InteractionRequest { id: id.to_owned() },
        threshold,
        extracted,
    );
    for (mutation_index, mutation) in externalized.extension_mutations.iter_mut().enumerate() {
        if let ExtensionMutation::Put { payload, .. } = mutation {
            let external = externalize_payload(
                payload,
                CheckpointBodySlot::InteractionMutationPayload {
                    id: id.to_owned(),
                    mutation_index,
                },
                threshold,
                extracted,
            );
            *payload = external;
        }
    }
    if let InteractionState::Resolved(response) = &record.state {
        let payload = externalize_payload(
            &response.payload,
            CheckpointBodySlot::InteractionResponsePayload { id: id.to_owned() },
            threshold,
            extracted,
        );
        let mut context = Vec::with_capacity(response.context.len());
        for (content_index, item) in response.context.iter().enumerate() {
            context.push(externalize_content(
                item,
                CheckpointBodySlot::InteractionResponseContent {
                    id: id.to_owned(),
                    content_index,
                },
                threshold,
                extracted,
            ));
        }
        externalized.state = InteractionState::Resolved(InteractionResponse { payload, context });
    }
    externalized
}

/// Replaces one live permission record's oversized prompt and decision bodies with references.
fn externalize_permission(
    id: &str,
    record: &PermissionRecord,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> PermissionRecord {
    let mut externalized = record.clone();
    externalized.payload = externalize_payload(
        &record.payload,
        CheckpointBodySlot::PermissionPayload { id: id.to_owned() },
        threshold,
        extracted,
    );
    if let Some(response) = &record.response {
        externalized.response = Some(externalize_payload(
            response,
            CheckpointBodySlot::PermissionResponse { id: id.to_owned() },
            threshold,
            extracted,
        ));
    }
    externalized
}

/// Rebuilds one pending delivery with its oversized bodies replaced by references.
fn externalize_delivery(
    delivery: &ToolDelivery,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> ToolDelivery {
    let output = &delivery.output;
    let mut data = output.result().tool_data().clone();
    if let ToolData::Value(value) = &data
        && externalize_json(
            value,
            CheckpointBodySlot::DeliveryData {
                call_id: delivery.call_id.clone(),
            },
            threshold,
            extracted,
        )
    {
        data = ToolData::Absent;
    }
    let details = output
        .details()
        .filter(|value| {
            !externalize_json(
                value,
                CheckpointBodySlot::DeliveryDetails {
                    call_id: delivery.call_id.clone(),
                },
                threshold,
                extracted,
            )
        })
        .cloned();
    let context = output
        .content()
        .iter()
        .enumerate()
        .map(|(content_index, content)| {
            externalize_content(
                content,
                CheckpointBodySlot::DeliveryOutputContext {
                    call_id: delivery.call_id.clone(),
                    content_index,
                },
                threshold,
                extracted,
            )
        })
        .collect();
    // A frozen output only carries an interaction request while it awaits its host answer, so the
    // request is externalized exactly when the rebuild below will restore it.
    let interaction = match output.control() {
        ToolControl::AwaitInteraction => output.interaction().map(|payload| {
            externalize_payload(
                payload,
                CheckpointBodySlot::DeliveryInteraction {
                    call_id: delivery.call_id.clone(),
                },
                threshold,
                extracted,
            )
        }),
        ToolControl::Continue | ToolControl::EndTurn | ToolControl::SkipRemaining(_) => None,
    };
    let delivered_context = delivery
        .delivered_context
        .iter()
        .enumerate()
        .map(|(content_index, content)| {
            externalize_content(
                content,
                CheckpointBodySlot::DeliveryDeliveredContext {
                    call_id: delivery.call_id.clone(),
                    content_index,
                },
                threshold,
                extracted,
            )
        })
        .collect();

    ToolDelivery {
        target: delivery.target.clone(),
        call_id: delivery.call_id.clone(),
        tool_id: delivery.tool_id.clone(),
        output: rebuild_tool_output(data, context, details, interaction, output)
            .expect("a producer ToolOutput awaiting interaction carries its request"),
        delivered_context,
        outcome: delivery.outcome.clone(),
        cancellation_cause: delivery.cancellation_cause.clone(),
    }
}

/// Replaces one context content body when it is larger than the threshold.
fn externalize_content(
    content: &ContextContent,
    slot: CheckpointBodySlot,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> ContextContent {
    match content {
        ContextContent::Text { text } if text.len() > threshold => {
            let bytes = text.as_bytes().to_vec();
            record_body(CheckpointBodyKind::Text, slot, bytes, extracted, |_| {
                Some(ContextContent::Text {
                    text: Arc::from(""),
                })
            })
            .unwrap_or_else(|| content.clone())
        }
        ContextContent::Opaque { payload } | ContextContent::Media { payload }
            if payload.byte_len() > threshold =>
        {
            let bytes = payload.content().as_bytes().to_vec();
            let media = matches!(content, ContextContent::Media { .. });
            let format = payload.format().to_owned();
            let version = payload.version();
            let kind = if media {
                CheckpointBodyKind::Media { format, version }
            } else {
                CheckpointBodyKind::Opaque { format, version }
            };
            let placeholder = OpaquePayload::new(payload.format(), payload.version(), "")
                .map(|payload| {
                    if media {
                        ContextContent::Media { payload }
                    } else {
                        ContextContent::Opaque { payload }
                    }
                })
                .ok();
            record_body(kind, slot, bytes, extracted, |_| placeholder)
                .unwrap_or_else(|| content.clone())
        }
        // A resource reference is already a stable identity its own owner resolves; the checkpoint
        // neither duplicates nor re-externalizes it.
        ContextContent::Text { .. }
        | ContextContent::Resource { .. }
        | ContextContent::Media { .. }
        | ContextContent::Opaque { .. } => content.clone(),
    }
}

fn externalize_json(
    value: &Value,
    slot: CheckpointBodySlot,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> bool {
    let Ok(bytes) = serde_json::to_vec(value) else {
        return false;
    };
    bytes.len() > threshold
        && record_body(CheckpointBodyKind::Json, slot, bytes, extracted, |_| {
            Some(())
        })
        .is_some()
}

fn json_from_body(kind: &CheckpointBodyKind, bytes: &[u8]) -> Result<Value, CheckpointBodyError> {
    if !matches!(kind, CheckpointBodyKind::Json) {
        return Err(CheckpointBodyError::InvalidBody);
    }
    serde_json::from_slice(bytes).map_err(|_| CheckpointBodyError::InvalidBody)
}

/// Replaces one opaque payload body when it is larger than the threshold.
fn externalize_payload(
    payload: &OpaquePayload,
    slot: CheckpointBodySlot,
    threshold: usize,
    extracted: &mut Vec<ExtractedCheckpointBody>,
) -> OpaquePayload {
    if payload.byte_len() <= threshold {
        return payload.clone();
    }
    let bytes = payload.content().as_bytes().to_vec();
    let kind = CheckpointBodyKind::Opaque {
        format: payload.format().to_owned(),
        version: payload.version(),
    };
    record_body(kind, slot, bytes, extracted, |_| {
        OpaquePayload::new(payload.format(), payload.version(), "").ok()
    })
    .unwrap_or_else(|| payload.clone())
}

/// Records one extracted body and returns the value that replaces it in the checkpoint.
///
/// Nothing is recorded when the replacement cannot be built: the body stays inline instead of
/// leaving a manifest entry with no matching placeholder.
fn record_body<T>(
    kind: CheckpointBodyKind,
    slot: CheckpointBodySlot,
    bytes: Vec<u8>,
    extracted: &mut Vec<ExtractedCheckpointBody>,
    placeholder: impl FnOnce(&[u8]) -> Option<T>,
) -> Option<T> {
    // A slot is unique inside one manifest: a second body claiming the same slot stays inline, so a
    // reference can never be restored into the wrong place.
    if extracted.iter().any(|body| body.entry.slot == slot) {
        return None;
    }
    let replacement = placeholder(&bytes)?;
    let reference = CheckpointBodyReference::of(&bytes);
    extracted.push(ExtractedCheckpointBody {
        entry: CheckpointExternalBody {
            slot,
            body: kind,
            reference,
        },
        bytes,
    });
    Some(replacement)
}

/// Whether `content` is exactly the placeholder the manifest entry implies.
fn content_is_placeholder(content: &ContextContent, kind: &CheckpointBodyKind) -> bool {
    match (content, kind) {
        (ContextContent::Text { text }, CheckpointBodyKind::Text) => text.is_empty(),
        (ContextContent::Opaque { payload }, CheckpointBodyKind::Opaque { .. }) => {
            opaque_is_placeholder(payload, kind)
        }
        (ContextContent::Media { payload }, CheckpointBodyKind::Media { format, version }) => {
            payload.content().is_empty()
                && payload.format() == format.as_str()
                && payload.version() == *version
        }
        _ => false,
    }
}

/// Whether an opaque placeholder still carries the format and version of its extracted body.
fn opaque_matches_kind(payload: &OpaquePayload, kind: &CheckpointBodyKind) -> bool {
    matches!(
        kind,
        CheckpointBodyKind::Opaque { format, version }
            if payload.format() == format.as_str() && payload.version() == *version
    )
}

/// Whether an opaque body is exactly the placeholder the manifest entry implies.
fn opaque_is_placeholder(payload: &OpaquePayload, kind: &CheckpointBodyKind) -> bool {
    payload.content().is_empty() && opaque_matches_kind(payload, kind)
}

/// Human-readable identity of the slot one manifest entry names.
fn slot_label(slot: &CheckpointBodySlot) -> String {
    format!("{slot:?}")
}

/// Restores one context content body into the slot the manifest names.
fn restore_content(
    kind: &CheckpointBodyKind,
    bytes: &[u8],
    current: &ContextContent,
    slot: &CheckpointBodySlot,
) -> Result<ContextContent, CheckpointBodyError> {
    if !content_is_placeholder(current, kind) {
        return Err(CheckpointBodyError::SlotMismatch(slot_label(slot)));
    }
    content_from_body(kind, bytes)
}

/// Restores one opaque payload body into the slot the manifest names.
fn restore_payload(
    kind: &CheckpointBodyKind,
    bytes: &[u8],
    current: &OpaquePayload,
    slot: &CheckpointBodySlot,
) -> Result<OpaquePayload, CheckpointBodyError> {
    if !opaque_is_placeholder(current, kind) {
        return Err(CheckpointBodyError::SlotMismatch(slot_label(slot)));
    }
    payload_from_body(kind, bytes)
}

/// Restores one context content body exactly as it was externalized.
fn content_from_body(
    kind: &CheckpointBodyKind,
    bytes: &[u8],
) -> Result<ContextContent, CheckpointBodyError> {
    let text = std::str::from_utf8(bytes).map_err(|_| CheckpointBodyError::InvalidBody)?;
    Ok(match kind {
        CheckpointBodyKind::Text => ContextContent::Text {
            text: Arc::from(text),
        },
        CheckpointBodyKind::Opaque { .. } => ContextContent::Opaque {
            payload: payload_from_body(kind, bytes)?,
        },
        CheckpointBodyKind::Media { format, version } => ContextContent::Media {
            payload: OpaquePayload::new(format.as_str(), *version, text)
                .map_err(|_| CheckpointBodyError::InvalidBody)?,
        },
        CheckpointBodyKind::Json => return Err(CheckpointBodyError::InvalidBody),
    })
}

/// Restores one opaque payload body exactly as it was externalized.
fn payload_from_body(
    kind: &CheckpointBodyKind,
    bytes: &[u8],
) -> Result<OpaquePayload, CheckpointBodyError> {
    let text = std::str::from_utf8(bytes).map_err(|_| CheckpointBodyError::InvalidBody)?;
    match kind {
        CheckpointBodyKind::Opaque { format, version } => {
            OpaquePayload::new(format.as_str(), *version, text)
                .map_err(|_| CheckpointBodyError::InvalidBody)
        }
        CheckpointBodyKind::Text | CheckpointBodyKind::Media { .. } | CheckpointBodyKind::Json => {
            Err(CheckpointBodyError::InvalidBody)
        }
    }
}

/// One body a loader refills into a pending tool delivery.
///
/// The delivery is rebuilt from the parts it still carries after the refill, so the loader names
/// which part it restored instead of mutating a field the tool output does not expose.
enum DeliveryBody {
    LegacyPayload(OpaquePayload),
    Data(Value),
    Details(Value),
    OutputContext {
        content_index: usize,
        content: ContextContent,
    },
    DeliveredContext {
        content_index: usize,
        content: ContextContent,
    },
    Interaction(OpaquePayload),
}

/// Rebuilds a tool output from replaced parts, preserving every other frozen field.
fn rebuild_tool_output(
    data: ToolData,
    context: Vec<ContextContent>,
    details: Option<Value>,
    interaction: Option<OpaquePayload>,
    source: &ToolOutput,
) -> Result<ToolOutput, CheckpointBodyError> {
    let mut output = ToolOutput::new(ToolResult::new(data, context))
        .with_revealed_tools(source.revealed_tools().to_vec())
        .with_extension_mutations(source.extension_mutations().to_vec());
    if let Some(details) = details {
        output = output.with_details(details);
    }
    match source.control() {
        ToolControl::Continue => {}
        ToolControl::EndTurn => output = output.ending_turn(),
        ToolControl::SkipRemaining(reason) => output = output.skipping_remaining(reason),
        ToolControl::AwaitInteraction => {
            let interaction = interaction.ok_or(CheckpointBodyError::InvalidBody)?;
            output = output.with_interaction(interaction);
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_core::thread::{UsageSummary, input::InputPurpose};

    #[test]
    fn tool_result_checkpoint_externalizes_program_data_details_and_media() -> anyhow::Result<()> {
        use pl_core::{
            context::ContextSource,
            thread::{ToolDeliveryTarget, ToolOutcome},
            tool::{ToolFailureKind, opaque::ToolError},
        };
        use serde_json::json;

        let data = json!({"result": "正文🧭".repeat(CHECKPOINT_BODY_THRESHOLD_BYTES / 4)});
        let details = json!({"archive": "完整原件".repeat(CHECKPOINT_BODY_THRESHOLD_BYTES / 4)});
        let media = ContextContent::Media {
            payload: OpaquePayload::new(
                "media.test",
                1,
                "immutable".repeat(CHECKPOINT_BODY_THRESHOLD_BYTES / 4),
            )?,
        };
        let record = ContextRecord {
            id: "result-record".into(),
            turn_id: None,
            source: ContextSource::ToolResult {
                call_id: "call".into(),
                tool_id: "tool".into(),
            },
            content: Vec::new(),
            tool_data: ToolData::Value(data.clone()),
            tool_calls: Vec::new(),
        };
        let output = ToolOutput::from_data(data, vec![media]).with_details(details);
        let cancellation_cause = Arc::new(ToolError::operation(
            std::io::Error::other("checkpoint operation failed"),
            output.clone(),
        ));
        let delivery = ToolDelivery {
            target: ToolDeliveryTarget::CallResult,
            call_id: "call".into(),
            tool_id: "tool".into(),
            output,
            delivered_context: Vec::new(),
            outcome: ToolOutcome::Cancelled,
            cancellation_cause: Some(cancellation_cause),
        };
        let snapshot = ThreadSnapshot {
            context: ContextSnapshot {
                revision: 1,
                records: Arc::from([record]),
            },
            deliveries: Arc::from([delivery]),
            ..Default::default()
        };
        let checkpoint =
            ThreadCheckpoint::capture_transfer("checkpoint-result".into(), 0, snapshot);
        let (externalized, bodies) = checkpoint.externalize_bodies(CHECKPOINT_BODY_THRESHOLD_BYTES);
        assert_eq!(bodies.len(), 4);
        let head = serde_json::to_vec(&externalized)?;
        assert!(head.len() < CHECKPOINT_BODY_THRESHOLD_BYTES);
        let mut restored: ThreadCheckpoint = serde_json::from_slice(&head)?;
        for body in bodies {
            restored.materialize_body(&body.entry.reference, &body.bytes)?;
        }
        assert!(restored.is_materialized());
        let cause = restored.state.deliveries[0]
            .cancellation_cause
            .as_deref()
            .expect("restored cancellation cause");
        assert_eq!(cause.kind(), ToolFailureKind::Operation);
        assert_eq!(cause.to_string(), "checkpoint operation failed");
        assert_eq!(
            serde_json::to_value(restored)?,
            serde_json::to_value(checkpoint)?
        );
        Ok(())
    }

    #[test]
    fn tool_result_checkpoint_upgrades_v6_external_payload_without_adding_data()
    -> anyhow::Result<()> {
        use serde_json::json;

        let bytes = b"{ \"old\": \"original bytes\" }\n";
        let reference = CheckpointBodyReference::of(bytes);
        let base = ThreadCheckpoint::capture_transfer(
            "old-checkpoint".into(),
            0,
            ThreadSnapshot::default(),
        );
        let mut old = serde_json::to_value(base)?;
        old["schemaVersion"] = 6.into();
        old["state"]["deliveries"] = json!([{
            "target": {"kind":"callResult"}, "callId":"old-call", "toolId":"old-tool",
            "outcome":{"kind":"cancelled"},
            "output":{"payload":{"format":"old.opaque", "version":1, "content":""}, "context":[]},
            "deliveredContext":[{"kind":"text", "text":"original model view"}],
        }]);
        old["externalBodies"] = json!([{
            "slot": {"kind":"deliveryPayload", "callId":"old-call"},
            "body": {"kind":"opaque", "format":"old.opaque", "version":1}, "reference":reference,
        }]);
        let mut legacy = LegacyThreadCheckpoint::decode_value(old)?;
        assert!(legacy.materialize_body(&reference, b"wrong bytes").is_err());
        legacy.materialize_body(&reference, bytes)?;
        let checkpoint = legacy.into_current()?;
        let delivery = &checkpoint.state.deliveries[0];
        assert!(delivery.cancellation_cause.is_none());
        assert_eq!(delivery.output.data(), None);
        assert_eq!(
            delivery.output.details().unwrap()["legacyPayload"]["content"],
            std::str::from_utf8(bytes)?
        );
        assert_eq!(
            delivery.delivered_context,
            [ContextContent::Text {
                text: "original model view".into()
            }]
        );
        Ok(())
    }

    #[test]
    fn schema_4_checkpoint_decode_legacy_defaults_new_fields_and_flattens_usage() {
        let seed =
            ThreadCheckpoint::capture("legacy-v4".into(), 1, ThreadSnapshot::default()).unwrap();
        let mut value = serde_json::to_value(&seed).unwrap();
        value["schemaVersion"] = serde_json::json!(4);
        let flat_usage = usage::LegacyUsageSummary::from(UsageSummary::default());
        let state = value["state"].as_object_mut().expect("state object");
        state.insert(
            "usageSummary".into(),
            serde_json::to_value(flat_usage).unwrap(),
        );
        state.remove("continuation");
        state.remove("execution");
        state.remove("executionSequence");
        state.remove("requiredDurableSequence");
        let envelope = serde_json::to_string(&value).unwrap();
        assert!(ThreadCheckpoint::is_legacy_schema(4));
        let decoded = ThreadCheckpoint::decode_legacy(&envelope).unwrap();
        assert_eq!(decoded.schema_version, ThreadCheckpoint::SCHEMA_VERSION);
        assert!(decoded.state.continuation.is_none());
        assert!(decoded.state.execution.is_none());
        assert_eq!(decoded.state.execution_sequence, 0);
        assert!(
            decoded
                .state
                .inputs
                .iter()
                .all(|record| record.input.purpose == InputPurpose::Message)
        );
        assert!(decoded.state.usage_summary.diagnostics.legacy_unknown);
    }
}
