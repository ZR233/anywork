//! Portable model-visible content. Business payloads never determine message authority.

use std::sync::Arc;

use pl_agent_tool::ToolData;
use serde::{Deserialize, Serialize};

use super::OpaquePayload;

/// Content independently projected by a producer from its complete business payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ContextContent {
    Text { text: Arc<str> },
    Resource { reference: ResourceReference },
    Media { payload: OpaquePayload },
    Opaque { payload: OpaquePayload },
}

/// Immutable retained-resource handle. Paths and provider file IDs belong to adapters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceReference {
    #[serde(rename = "resourceId")]
    id: String,
    #[serde(rename = "bytes")]
    byte_len: u64,
    media_type: String,
}

impl ResourceReference {
    /// Binds an owner-issued identity to a byte count and presentation media type.
    ///
    /// # Errors
    /// Rejects empty identifiers or media types.
    pub fn new(id: String, byte_len: u64, media_type: String) -> Result<Self, ResourceError> {
        let resource = Self {
            id,
            byte_len,
            media_type,
        };
        resource.validate()?;
        Ok(resource)
    }

    /// Validates portable metadata without assuming a storage format.
    ///
    /// # Errors
    /// Rejects empty identifiers or media types.
    pub fn validate(&self) -> Result<(), ResourceError> {
        if self.id.is_empty() || self.media_type.is_empty() {
            return Err(ResourceError::MissingIdentity);
        }
        Ok(())
    }

    /// Returns the resource owner's lookup identity.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the complete material length, independently of its model projection.
    pub fn byte_len(&self) -> u64 {
        self.byte_len
    }

    /// Returns the declared media type for this presentation.
    pub fn media_type(&self) -> &str {
        &self.media_type
    }

    /// Compares material identity independently of presentation metadata.
    pub fn same_material(&self, other: &Self) -> bool {
        self.id == other.id && self.byte_len == other.byte_len
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResourceError {
    #[error("resource identity and media type must not be empty")]
    MissingIdentity,
    #[error("resource length differs from its recorded byte count")]
    LengthMismatch,
}

/// Model-message attribution and content. Tools supply content, not the source role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextRecord {
    pub id: String,
    pub turn_id: Option<String>,
    pub source: ContextSource,
    pub content: Vec<ContextContent>,
    /// Author-supplied program data, valid only for tool results.
    #[serde(default, skip_serializing_if = "ToolData::is_absent")]
    pub tool_data: ToolData,
    /// Framework calls emitted by this assistant record, preserved for protocol replay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<crate::model::ModelToolCall>,
}

/// Framework attribution, without application-specific event kinds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ContextSource {
    Instruction,
    /// A complete host instruction revision, replacing the named predecessor.
    InstructionSnapshot {
        revision: u64,
        content_hash: String,
        replaces: Option<String>,
    },
    User,
    Assistant,
    Runtime {
        source_id: String,
    },
    /// Host-managed current facts; ordinary runtime messages are independent task input.
    RuntimeFact {
        source_id: String,
    },
    /// An explicitly delivered agent message; never replaced as a current host fact.
    AgentMessage {
        source_id: String,
        purpose: AgentMessageKind,
    },
    ToolResult {
        call_id: String,
        tool_id: String,
    },
}

/// Dispatch ownership is explicit. Old messages retain unknown purpose during migration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentMessageKind {
    Task,
    Report,
    #[default]
    Unclassified,
}
impl AgentMessageKind {
    pub fn is_unclassified(&self) -> bool {
        *self == Self::Unclassified
    }
}

/// A frozen model context version, shared without copying content or interpreting payloads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextSnapshot {
    pub revision: u64,
    pub records: super::ContextRecords,
}

/// Invalid framework relationships in a context replacement or restored snapshot.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContextError {
    #[error("empty or duplicate context record identity: {0}")]
    RecordIdentity(String),
    #[error("tool calls require assistant attribution")]
    InvalidCallSource,
    #[error("program data requires tool-result attribution: {0}")]
    InvalidToolDataSource(String),
    #[error("empty or duplicate tool call identity: {0}")]
    CallIdentity(String),
    #[error("tool result does not match an outstanding call: {0}")]
    UnmatchedResult(String),
    #[error("context contains unresolved tool calls")]
    PendingCalls,
    #[error("tool-call batch is interrupted by a non-result record: {0}")]
    InterruptedBatch(String),
}

impl ContextSnapshot {
    /// Finds an earlier call in the same assistant response as the given call.
    pub fn preceding_call(
        &self,
        call_id: &str,
        index: usize,
    ) -> Option<&crate::model::ModelToolCall> {
        let (position, ordinal) = self.records.call_rank(call_id)?;
        (index < ordinal).then(|| &self.records[position].tool_calls[index])
    }

    /// Validates framework relationships without decoding text, resources or opaque payloads.
    ///
    /// # Errors
    /// Rejects identity conflicts, forged call attribution, unmatched results and unfinished pairs.
    pub fn validate_complete(&self) -> Result<(), ContextError> {
        if !self.validate_relationships(false)?.is_empty() {
            return Err(ContextError::PendingCalls);
        }
        Ok(())
    }

    /// Validates record relationships and returns outstanding calls without executing them.
    ///
    /// # Errors
    /// Rejects identity conflicts, invalid call sources and unmatched results.
    pub fn pending_calls(&self) -> Result<Vec<crate::model::ModelToolCall>, ContextError> {
        Ok(self
            .validate_relationships(false)?
            .into_values()
            .cloned()
            .collect())
    }

    /// Validates a read-only model projection, not a commit or a resumption of tool work.
    /// Instructions may be deferred and missing results synthesized by the outbound codec.
    ///
    /// # Errors
    /// Rejects duplicate identities, forged attribution, and results outside their call batch.
    pub fn validate_for_replay(&self) -> Result<(), ContextError> {
        self.validate_relationships(true).map(|_| ())
    }

    // The persistent indexes point at the first occurrence. Compare positions rather than
    // record pointers because a malformed concatenation can reuse the same payload twice.
    // Only the currently unfinished assistant batch needs temporary storage.
    fn validate_relationships(
        &self,
        replay: bool,
    ) -> Result<std::collections::BTreeMap<&str, &crate::model::ModelToolCall>, ContextError> {
        let mut pending = std::collections::BTreeMap::new();
        for (position, record) in self.records.iter().enumerate() {
            if !pending.is_empty() && !matches!(record.source, ContextSource::ToolResult { .. }) {
                if !replay {
                    return Err(ContextError::InterruptedBatch(record.id.clone()));
                }
                if !matches!(
                    record.source,
                    ContextSource::Instruction | ContextSource::InstructionSnapshot { .. }
                ) {
                    pending.clear();
                }
            }

            if record.id.is_empty() || self.records.record_position(&record.id) != Some(position) {
                return Err(ContextError::RecordIdentity(record.id.clone()));
            }
            if !record.tool_calls.is_empty() && record.source != ContextSource::Assistant {
                return Err(ContextError::InvalidCallSource);
            }
            if !record.tool_data.is_absent()
                && !matches!(record.source, ContextSource::ToolResult { .. })
            {
                return Err(ContextError::InvalidToolDataSource(record.id.clone()));
            }
            for (ordinal, call) in record.tool_calls.iter().enumerate() {
                if call.call_id.is_empty()
                    || call.tool_id.is_empty()
                    || self.records.call_rank(&call.call_id) != Some((position, ordinal))
                {
                    return Err(ContextError::CallIdentity(call.call_id.clone()));
                }
                pending.insert(call.call_id.as_str(), call);
            }
            if let ContextSource::ToolResult { call_id, tool_id } = &record.source
                && pending.remove(call_id.as_str()).map(|call| &call.tool_id) != Some(tool_id)
            {
                return Err(ContextError::UnmatchedResult(call_id.clone()));
            }
        }
        Ok(pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_shared_record_and_reused_call_id_fail_at_their_second_position() {
        let call = crate::model::ModelToolCall {
            call_id: "call".into(),
            tool_id: "tool".into(),
            arguments: OpaquePayload::text("{}"),
            presentation_contract: None,
            rejection: None,
        };
        let mut assistant = ContextRecord {
            id: "message".into(),
            turn_id: None,
            source: ContextSource::Assistant,
            content: vec![],
            tool_data: Default::default(),
            tool_calls: vec![],
        };
        let mut snapshot = ContextSnapshot {
            revision: 1,
            records: [assistant.clone()].into(),
        };
        let shared = snapshot.records.clone();
        snapshot.records.append(&shared);
        assert_eq!(
            snapshot.validate_complete(),
            Err(ContextError::RecordIdentity("message".into()))
        );

        assistant.tool_calls = vec![call.clone(), call];
        snapshot.records = [assistant].into();
        assert_eq!(
            snapshot.validate_complete(),
            Err(ContextError::CallIdentity("call".into()))
        );
    }

    #[test]
    fn only_paired_tool_results_can_carry_program_data() {
        let record: ContextRecord = serde_json::from_value(serde_json::json!({
            "id": "user",
            "source": { "kind": "user" },
            "content": [],
        }))
        .unwrap();
        assert!(record.tool_data.is_absent());
        let mut snapshot = ContextSnapshot {
            revision: 1,
            records: vec![record].into(),
        };
        assert_eq!(snapshot.validate_complete(), Ok(()));

        let mut invalid = snapshot.records[0].clone();
        invalid.tool_data = ToolData::Value(serde_json::Value::Null);
        snapshot.records = [invalid].into();
        assert_eq!(
            snapshot.validate_complete(),
            Err(ContextError::InvalidToolDataSource("user".into()))
        );
    }
}
