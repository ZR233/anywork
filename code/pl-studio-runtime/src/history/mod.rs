//! Independent append-only History store, reader, and explicit legacy upgrade boundary.
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::module_name_repetitions
)]

mod db;
pub mod event;
mod reader;
mod run_capture;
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
pub(crate) use reader_regression_tests::insert_damaged_stage_fixture;
#[cfg(test)]
mod scale;

pub(crate) use event::{BusinessFactEnvelope, public_event};
pub use event::{EVENT_SCHEMA, EventDisplayHead, EventPayloadEnvelope, decode_event_envelope};
pub use reader::HistoryReader;
pub(crate) use reader::HistorySessionWindowFilter;
pub(crate) use run_capture::{RunHistoryLease, capture_lifecycle};
pub use store::{HistoryStore, HistoryStoreShare};
pub(crate) use types::milliseconds_from_seconds;
pub use types::*;
#[cfg(test)]
pub(crate) use upgrade::requires_history_upgrade;
pub(crate) use upgrade::{HistoryMaintenance, history_maintenance};
pub use upgrade::{UpgradeReport, UpgradeStatus, upgrade_history};
