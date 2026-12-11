//! Current append-only History, fixed-cut readers and scoped canonical capture.

mod db;
pub mod event;
pub mod maintenance;
mod reader;
mod resource_payload;
mod run_capture;
mod schema;
mod store;
mod token;
pub mod types;
mod validate;
mod writer_lease;

#[cfg(test)]
mod reader_regression_tests;
#[cfg(test)]
mod scale;

pub use event::{
    BusinessFactEnvelope, EVENT_SCHEMA, EventDisplayHead, EventPayloadEnvelope,
    decode_event_envelope, public_event,
};
pub use reader::{
    HistoryReader, HistorySessionWindowFilter, HistorySessionWindowItem, HistorySessionWindowPage,
};
pub use resource_payload::publish_event_resources;
pub use run_capture::{RunHistoryLease, capture_lifecycle};
pub use store::{HistoryStore, HistoryStoreShare};
pub use types::*;

mod work_window;
pub use work_window::{
    WorkContentField, WorkEndpoint, WorkFact, WorkInterval, WorkMemberAnchor, WorkMemberWindow,
    WorkRevision, WorkRevisionWindow,
};

pub fn milliseconds_from_seconds(seconds: i64) -> Result<i64> {
    seconds.checked_mul(1000).ok_or_else(|| {
        HistoryError::InvalidEvent("native timestamp exceeds the history millisecond range".into())
    })
}
