//! Runtime assembly and explicit legacy maintenance for History.

pub use pl_studio_storage::history::types::*;
pub(crate) use pl_studio_storage::history::{
    BusinessFactEnvelope, HistorySessionWindowFilter, RunHistoryLease, capture_lifecycle,
    public_event,
};
pub use pl_studio_storage::history::{
    EVENT_SCHEMA, EventDisplayHead, EventPayloadEnvelope, HistoryReader, HistoryStore,
    HistoryStoreShare, decode_event_envelope,
};

pub mod upgrade;
pub(crate) mod work_projection;
pub(crate) use pl_studio_storage::history::event;
#[cfg(test)]
mod run_capture_tests;
#[cfg(test)]
pub(crate) use upgrade::requires_history_upgrade;
pub(crate) use upgrade::{HistoryMaintenance, history_maintenance};
pub use upgrade::{UpgradeReport, UpgradeStatus, upgrade_history};

pub(crate) fn milliseconds_from_seconds(seconds: i64) -> Result<i64> {
    seconds.checked_mul(1000).ok_or_else(|| {
        HistoryError::InvalidEvent("native timestamp exceeds the history millisecond range".into())
    })
}
