//! Independent append-only history access for Native production consumers.

use anyhow::Result;

use crate::studio::StudioRuntime;

impl StudioRuntime {
    /// Opens a bounded history reader after protocol, Thread and permission checks.
    pub async fn open_history_reader(
        &self,
        thread_id: &str,
        history_protocol_version: u32,
    ) -> Result<crate::history::HistoryReader> {
        self.sessions()
            .open_history_reader(thread_id, history_protocol_version)
            .await
    }

    /// Reads the immutable typed detail of a Turn in this Thread, never arbitrary hidden bytes.
    pub async fn read_history_turn(
        &self,
        thread_id: &str,
        head: crate::history::HistoryTurnHead,
    ) -> Result<crate::Turn> {
        self.sessions().read_history_turn(thread_id, head).await
    }
}
