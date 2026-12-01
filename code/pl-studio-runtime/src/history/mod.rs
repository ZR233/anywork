//! Independent append-only History store, reader, chunked body codec, and legacy upgrade boundary.
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::module_name_repetitions
)]

pub mod body;
mod db;
mod inbox;
pub(crate) use inbox::inbox_receipt_event;
pub(crate) mod import;
mod legacy;
mod reader;
mod schema;
mod store;
mod token;
mod types;
pub mod upgrade;
mod validate;
mod writer_lease;

#[cfg(test)]
mod reader_regression_tests;
#[cfg(test)]
mod scale;

pub use body::{
    EventPayloadEnvelope, PendingBody, decode_event_envelope, pack_bodies, read_event_body_bytes,
    stream_body_reference,
};
pub use legacy::{
    HistoryInputHead, HistoryLegacyAttemptAccounting, HistoryLegacyAttemptAccountingPage,
    HistoryLegacyAttemptCoverage, HistoryLegacyAttemptOutcome,
};
pub(crate) use legacy::{legacy_attempt_coverage_event, legacy_attempt_event, legacy_input_event};
pub use reader::HistoryReader;
pub use store::{HistoryStore, HistoryStoreShare};
pub(crate) use types::milliseconds_from_seconds;
pub use types::*;
pub(crate) use upgrade::requires_history_upgrade;
pub use upgrade::{UpgradeReport, UpgradeStatus, upgrade_history};
