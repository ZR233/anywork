//! Session draft scope, durable first input, and coalesced publication.
mod direct;
mod files;
mod running;
mod service;
mod start;

use crate::records::ThreadRecord;
pub use direct::{DirectStartInput, bind_direct_start};
pub use files::{
    DraftScope, active_scope, find_active_scope, finish_discard, load_editable_draft,
    load_revision, read_draft, read_draft_at, read_draft_scope, read_draft_scope_at, read_json,
    resolve_active_scope, retire_scope_if_matches, save_edit, validate_path, write_draft,
    write_draft_at, write_json,
};
pub use pl_studio_protocol::DraftStartRequest;
pub(crate) use running::RunningStarts;
pub use running::StartClaim;
pub use service::{DraftWorkspaceHost, SessionDraftService, new_root_identity};
pub use start::{DraftStart, DraftStartState, FrozenRoot, Journal};

/// Studio 输入受理回执；实际 Turn 关联由 Thread 事实流提供。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioSubmitPromptResponse {
    pub thread_id: String,
    pub input_id: String,
    pub cursor: u64,
}

/// Result of creating a root Thread and accepting its first Turn.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioStartNewThreadResponse {
    pub thread: ThreadRecord,
    pub submission: StudioSubmitPromptResponse,
}
