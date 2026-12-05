//! Independent append-only History store, reader, chunked body codec, and legacy upgrade boundary.
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::module_name_repetitions
)]

pub mod body;
mod db;
pub(crate) mod import;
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
pub(crate) use reader_regression_tests::insert_damaged_stage_fixture;
#[cfg(test)]
mod scale;

pub use body::{
    ContentCatalog, EVENT_SCHEMA, EventData, EventDisplayHead, EventPayloadEnvelope, PendingBody,
    decode_event_envelope, pack_bodies, prepare_event_envelope, read_event_body_bytes,
    resolve_event_data, stream_body_reference,
};
pub(crate) use body::{EVENT_DATA, public_event};
pub use reader::HistoryReader;
pub use store::{HistoryStore, HistoryStoreShare};
pub(crate) use types::milliseconds_from_seconds;
pub use types::*;
#[cfg(test)]
pub(crate) use upgrade::requires_history_upgrade;
pub(crate) use upgrade::{HistoryMaintenance, history_maintenance};
pub use upgrade::{UpgradeReport, UpgradeStatus, upgrade_history};
