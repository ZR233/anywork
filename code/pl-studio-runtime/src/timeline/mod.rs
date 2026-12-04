//! Unified Native timeline, live status state machine, and MetaEventBus data layer.

pub mod conversation_feed;
pub mod decoder;
pub mod live_status_layer;
pub mod member_decoder;
pub(crate) use member_decoder::decode_execution;
pub mod meta_bus;
pub mod models;
pub(crate) mod public_tool_history;
mod session_detail;
pub mod timeline_layer;

#[cfg(test)]
mod tests;

pub use conversation_feed::{ConversationFeed, FeedCloseHandle, SessionMetaLayer};
#[cfg(test)]
pub(crate) use decoder::fold_work_group_members;
pub use decoder::{
    boundary_item_id, decode_boundary_item, summarize_work_group, work_group_item_id,
};
pub use live_status_layer::{
    LiveStatusDataLayer, STREAMING_TEXT_COALESCE_INTERVAL, latest_reasoning_summary_preview,
};
pub use member_decoder::{decode_work_group_member, merge_work_group_member};
pub use meta_bus::MetaEventBus;
pub use models::*;
pub use session_detail::{SessionDetailKind, SessionDetailWindow};
pub use timeline_layer::{BODY_CHUNK_READ_BYTES, DEFAULT_TIMELINE_PAGE_ROWS, TimelineDataLayer};
