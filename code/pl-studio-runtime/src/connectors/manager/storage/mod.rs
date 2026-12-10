//! Host assembly of the connector ledger and the retained read-only legacy decoder.
use std::path::PathBuf;

pub(super) use pl_studio_connectors::bot_store::BotStateStore;
#[cfg(test)]
pub(super) use pl_studio_connectors::send_ledger::{SendRecord, SendRecordStatus, SendSegmentFact};

pub(super) fn bot_store(path: PathBuf) -> BotStateStore {
    BotStateStore::new(
        path,
        pl_studio_migration::bot_state::load_state,
        pl_studio_migration::bot_state::load_ledger,
        |error| {
            crate::studio::startup::migration_error(
                "connector send receipt",
                "initialization",
                error,
            )
        },
    )
}

#[cfg(test)]
#[path = "send/tests.rs"]
mod send_tests;
#[cfg(test)]
mod tests;
