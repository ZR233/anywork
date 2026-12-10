//! Independent append-only history access for Native production consumers.

use anyhow::Result;

use super::SessionReadOwner;
use crate::studio::StudioRuntime;

impl SessionReadOwner {
    /// Opens a bounded history reader after protocol, Thread and permission checks.
    ///
    /// This path never loads `current.json`, activates an execution owner, flushes a writer, or
    /// waits for current persistence. A missing database is a visible NotFound error, never an
    /// empty-history substitute.
    pub(in crate::studio::runtime) async fn open_history_reader(
        &self,
        thread_id: &str,
        history_protocol_version: u32,
    ) -> Result<crate::history::HistoryReader> {
        self.canonical()
            .open_history_reader(
                thread_id,
                history_protocol_version,
                self.store.open_history_database_read_only(thread_id),
            )
            .await
    }
}

impl StudioRuntime {
    /// Opens a bounded history reader after protocol, Thread and permission checks.
    pub async fn open_history_reader(
        &self,
        thread_id: &str,
        history_protocol_version: u32,
    ) -> Result<crate::history::HistoryReader> {
        self.session_reads
            .open_history_reader(thread_id, history_protocol_version)
            .await
    }

    /// Reads the immutable typed detail of a Turn in this Thread, never arbitrary hidden bytes.
    pub async fn read_history_turn(
        &self,
        thread_id: &str,
        head: crate::history::HistoryTurnHead,
    ) -> Result<crate::Turn> {
        self.session_reads
            .canonical()
            .read_history_turn(
                thread_id,
                head,
                self.store.open_history_database_read_only(thread_id),
            )
            .await
    }
}
