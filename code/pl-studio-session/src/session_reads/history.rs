//! Native history reads stay on the Storage owner's existing reader/deletion gate.
use std::{future::Future, path::Path};

use anyhow::{Context, Result};
use pl_studio_protocol::{StudioError, StudioErrorCode, StudioErrorReason, Turn};
use pl_studio_storage::{
    history::{
        HISTORY_PROTOCOL_VERSION, HistoryLimits, HistoryReader, HistoryStore, HistoryTurnHead,
    },
    studio_store::StudioStorage,
};

use super::SessionReads;

/// One path to the current Storage reader gate, for authorized and server-internal callers.
/// The host supplies only the physical cold open, including any old-format check.
pub async fn open_native_history(
    storage: &StudioStorage,
    thread_id: &str,
    committed_only: bool,
    open_cold: impl Future<Output = Result<HistoryReader>>,
) -> Result<HistoryReader> {
    storage
        .thread_persistence()
        .open_history_reader(
            thread_id,
            committed_only,
            storage.ensure_delete_read_allowed(thread_id),
            open_cold,
        )
        .await
}

/// A physical format check used by builds that cannot read older History journals.
pub type ColdHistoryFormatCheck =
    for<'a> fn(&'a Path, &'a Path, &'a str) -> futures::future::BoxFuture<'a, Result<()>>;

/// Cold open only: check deletion, resolve the canonical registered path, and open read-only.
pub async fn open_history_database_read_only(
    storage: &StudioStorage,
    thread_id: &str,
    check_format: Option<ColdHistoryFormatCheck>,
) -> Result<HistoryReader> {
    storage.ensure_delete_read_allowed(thread_id).await?;
    let paths = storage.registered_session_paths(thread_id)?;
    let path = paths.history_database();
    if let Some(check_format) = check_format {
        check_format(&path, paths.root(), thread_id).await?;
    }
    if !tokio::fs::try_exists(&path).await? {
        return Err(StudioError::new(
            StudioErrorCode::NotFound,
            "Thread history database does not exist",
            false,
        )
        .into());
    }
    HistoryStore::open_reader(path, thread_id, HistoryLimits::default())
        .await
        .map_err(anyhow::Error::from)
}

impl SessionReads<'_> {
    /// A version error precedes directory and permission checks. Missing databases remain errors.
    pub async fn open_history_reader(
        &self,
        thread_id: &str,
        version: u32,
        open_cold: impl Future<Output = Result<HistoryReader>>,
    ) -> Result<HistoryReader> {
        if version != HISTORY_PROTOCOL_VERSION {
            return Err(StudioError::new(
                StudioErrorCode::Protocol,
                "unsupported Native history protocol version",
                false,
            )
            .with_reason(
                StudioErrorReason::ProtocolVersionMismatch,
                serde_json::json!({"expected": HISTORY_PROTOCOL_VERSION, "received": version}),
            )
            .into());
        }
        self.read_authorized_thread(thread_id)?;
        open_native_history(self.storage, thread_id, false, open_cold).await
    }

    /// Reads only a typed immutable Turn detail and always closes the acquired reader.
    pub async fn read_history_turn(
        &self,
        thread_id: &str,
        head: HistoryTurnHead,
        open_cold: impl Future<Output = Result<HistoryReader>>,
    ) -> Result<Turn> {
        let resources = self.storage.session_resources(thread_id)?;
        let reader = self
            .open_history_reader(thread_id, HISTORY_PROTOCOL_VERSION, open_cold)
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

pub(super) async fn history_turn(
    reader: &pl_studio_storage::history::HistoryReader,
    resources: &pl_studio_storage::resource_store::FileResourceStore,
    head: pl_studio_storage::history::HistoryTurnHead,
) -> Result<Turn> {
    let detail_event_id = head.detail_event_id.clone().ok_or_else(|| {
        anyhow::anyhow!(
            "history Turn {} has no immutable original detail",
            head.turn_id
        )
    })?;
    let detail = reader
        .read_event(
            detail_event_id,
            pl_studio_storage::history::HistoryDemand {
                max_rows: 1,
                max_bytes: 1024 * 1024,
            },
        )
        .await
        .map_err(anyhow::Error::from)?;
    anyhow::ensure!(
        detail.payload_schema == "anywork.turn/1"
            && detail.row_scope == Some(pl_studio_storage::history::HistoryBusinessRowScope::Turn)
            && detail.turn_id.as_deref() == Some(head.turn_id.as_str()),
        "History detail belongs to another Turn"
    );
    let payload: serde_json::Value = serde_json::from_str(&detail.payload_json)?;
    let Some(bytes) = pl_studio_storage::thread_writer::resources::read_material(
        resources,
        &payload["content"]["turn_detail"],
        None,
    )
    .await?
    else {
        anyhow::bail!("history Turn {} detail body is missing", head.turn_id);
    };
    let turn: Turn = serde_json::from_slice(&bytes).context("decode immutable Turn detail")?;
    anyhow::ensure!(
        turn.id == head.turn_id,
        "History Turn detail identity differs"
    );
    Ok(turn)
}
