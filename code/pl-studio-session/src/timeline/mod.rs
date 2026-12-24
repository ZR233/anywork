//! Unified Native timeline, live status state machine, and presentation read-model layer.

pub mod conversation_feed;
pub mod decoder;
pub mod live_status_layer;
pub mod member_decoder;
pub use member_decoder::decode_execution;
pub mod models;
pub mod presentation_source;
mod session_detail;
pub mod timeline_layer;

#[cfg(test)]
mod exec_history_tests;
#[cfg(test)]
#[path = "../../tests/support/history_events.rs"]
mod test_events;
#[cfg(test)]
mod tests;
pub(crate) mod work_projection;
#[cfg(test)]
pub(crate) use decoder::fold_work_group_members;

pub use conversation_feed::{ConversationFeed, FeedCloseHandle, SessionMetaLayer};
pub use decoder::{boundary_item_id, decode_boundary_item, work_group_item_id};
pub use live_status_layer::{
    LiveStatusDataLayer, STREAMING_TEXT_COALESCE_INTERVAL, latest_reasoning_summary_preview,
};
pub use member_decoder::{decode_work_group_member, merge_work_group_member};
pub use models::*;
pub use presentation_source::ThreadPresentationSource;
pub use session_detail::{SessionDetailKind, SessionDetailWindow};
pub use timeline_layer::TimelineDataLayer;
pub use timeline_layer::resource_read_error;
