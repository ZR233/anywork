#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::module_name_repetitions
)]

pub mod bot_config;
pub mod bot_directories;
pub mod bot_store;
pub mod channel_output;
pub mod connection_owner;
pub mod conversation_lanes;
pub mod conversation_reply;
pub mod display_delivery;
pub mod manager;
pub mod native_turn;
pub mod occupancy;
pub mod platforms;
pub mod port;
pub mod rate;
pub mod registration;
pub mod send_ledger;
pub mod state_file;
pub mod types;

pub use pl_studio_protocol::new_id;
pub use rate::{SendPermit, SendRate};

use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn unix_seconds() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs()),
    )
    .unwrap_or(i64::MAX)
}
