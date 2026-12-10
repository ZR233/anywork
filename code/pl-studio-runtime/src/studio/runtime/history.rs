//! Independent append-only history access for Native production consumers.

use crate::{StudioError, StudioErrorCode, StudioErrorReason};
use anyhow::{Context, Result};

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
        if history_protocol_version != crate::history::HISTORY_PROTOCOL_VERSION {
            return Err(anyhow::Error::new(
                StudioError::new(
                    StudioErrorCode::Protocol,
                    "unsupported Native history protocol version",
                    false,
                )
                .with_reason(
                    StudioErrorReason::ProtocolVersionMismatch,
                    serde_json::json!({
                        "expected": crate::history::HISTORY_PROTOCOL_VERSION,
                        "received": history_protocol_version,
                    }),
                ),
            ));
        }
        let thread = self.read_protocol_thread(thread_id).await?;
        self.check_thread_read_access(&thread)?;
        self.store.open_history_reader(thread_id).await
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
        let resources = self.store.session_resources(thread_id)?;
        let reader = self
            .open_history_reader(thread_id, crate::history::HISTORY_PROTOCOL_VERSION)
            .await?;
        let result = history_turn(&reader, &resources, head).await;
        reader.close().await;
        let turn = result?;
        anyhow::ensure!(
            turn.thread_id == thread_id,
            "History Turn belongs to another Thread"
        );
        Ok(turn)
    }
}

pub(crate) async fn history_turn(
    reader: &crate::history::HistoryReader,
    resources: &pl_studio_storage::resource_store::FileResourceStore,
    head: crate::history::HistoryTurnHead,
) -> Result<crate::Turn> {
    let detail_event_id = head.detail_event_id.clone().ok_or_else(|| {
        anyhow::anyhow!(
            "history Turn {} has no immutable original detail",
            head.turn_id
        )
    })?;
    let detail = reader
        .read_event(
            detail_event_id,
            crate::history::HistoryDemand {
                max_rows: 1,
                max_bytes: 1024 * 1024,
            },
        )
        .await
        .map_err(anyhow::Error::from)?;
    anyhow::ensure!(
        detail.payload_schema == "anywork.turn/1"
            && detail.row_scope == Some(crate::history::HistoryBusinessRowScope::Turn)
            && detail.turn_id.as_deref() == Some(head.turn_id.as_str()),
        "History detail belongs to another Turn"
    );
    let payload: serde_json::Value = serde_json::from_str(&detail.payload_json)?;
    let Some(bytes) = crate::studio::history_resources::read_material(
        resources,
        &payload["content"]["turn_detail"],
        None,
    )
    .await?
    else {
        anyhow::bail!("history Turn {} detail body is missing", head.turn_id);
    };
    let turn: crate::Turn =
        serde_json::from_slice(&bytes).context("decode immutable Turn detail")?;
    anyhow::ensure!(
        turn.id == head.turn_id,
        "History Turn detail identity differs"
    );
    Ok(turn)
}
