//! Connector state store; retained legacy decoders are assembled by the host.
pub(super) use crate::bot_store::BotStateStore;
#[cfg(test)]
pub(super) use crate::send_ledger::{SendRecord, SendRecordStatus, SendSegmentFact};

#[cfg(test)]
#[path = "send/tests.rs"]
mod send_tests;
#[cfg(test)]
mod tests;
