//! Runtime assembly for current History.

pub use pl_studio_storage::history::types::*;
pub(crate) use pl_studio_storage::history::{
    BusinessFactEnvelope, HistorySessionWindowFilter, RunHistoryLease, capture_lifecycle,
    public_event,
};
pub use pl_studio_storage::history::{
    EVENT_SCHEMA, EventDisplayHead, EventPayloadEnvelope, HistoryReader, HistoryStore,
    HistoryStoreShare, decode_event_envelope,
};

pub(crate) mod work_projection;
pub(crate) use pl_studio_storage::history::event;
#[cfg(test)]
mod run_capture_tests;

pub(crate) fn milliseconds_from_seconds(seconds: i64) -> Result<i64> {
    seconds.checked_mul(1000).ok_or_else(|| {
        HistoryError::InvalidEvent("native timestamp exceeds the history millisecond range".into())
    })
}
