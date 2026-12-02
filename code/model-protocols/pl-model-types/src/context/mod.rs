//! Thread-owned context semantics and producer-owned opaque content.

mod content;
mod payload;

pub use content::{
    AgentMessageKind, ContextContent, ContextError, ContextRecord, ContextSnapshot, ContextSource,
    ResourceError, ResourceReference,
};
pub use payload::{OpaquePayload, PayloadError};

mod resource;
pub use resource::{
    CancellationToken, ResourceAccess, ResourceReadError, ResourceReader, VerifiedSource,
};

/// Stable identity of actual UTF-8 or binary content, without interpreting its format.
pub fn content_hash(content: &[u8]) -> String {
    use sha2::Digest;
    format!("sha256:{}", hex::encode(sha2::Sha256::digest(content)))
}

/// Explicit host-selected context transformation, independent of summarizer implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum ContextReplacementReason {
    Compaction,
    Rewind,
    Rebuild,
}

/// Candidate context supplied by a trusted host, with compare-and-swap admission.
#[derive(Debug)]
pub struct ReplaceContext {
    pub expected_revision: u64,
    pub reason: ContextReplacementReason,
    pub records: Vec<ContextRecord>,
}
