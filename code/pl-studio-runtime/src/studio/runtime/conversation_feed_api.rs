//! Unified conversation feed & session metadata API for Native & cold threads.
//!
//! Live threads borrow the resident observation owner's prepared source. Cold threads read saved
//! pause information and history without preparing storage or activating execution.

use anyhow::Result;

use crate::history::HistoryReader;
use crate::studio::runtime::{SessionReadOwner, StudioRuntime};
use crate::timeline::{ConversationFeed, SessionMetaSnapshot};

#[cfg(test)]
mod tests;

impl SessionReadOwner {
    /// Read a committed visible resource or an owned attachment without opening a feed.
    pub(in crate::studio::runtime) async fn read_resource_window(
        &self,
        thread_id: &str,
        resource_id: &str,
        offset: u64,
        max_bytes: u32,
    ) -> std::result::Result<pl_studio_storage::resource_store::ResourceWindow, crate::StudioError>
    {
        use crate::{StudioError, StudioErrorCode};
        fn public_error(error: anyhow::Error) -> StudioError {
            error.downcast::<StudioError>().unwrap_or_else(|_| {
                StudioError::new(
                    StudioErrorCode::Internal,
                    "Could not read thread resource",
                    false,
                )
            })
        }
        // Resource ownership belongs to a directory member, not a Native Thread projection.
        let member = self
            .directory_member(thread_id)
            .map_err(public_error)?
            .ok_or_else(|| StudioError::not_found("session"))?;
        self.ensure_member_read_access(thread_id, &member.session.workspace_id)
            .map_err(public_error)?;
        let reader = match self.store.open_committed_history_reader(thread_id).await {
            Ok(reader) => Some(reader),
            Err(error)
                if error
                    .downcast_ref::<StudioError>()
                    .is_some_and(|error| error.code == StudioErrorCode::NotFound) =>
            {
                None
            }
            Err(error) => return Err(public_error(error)),
        };
        let resolved = crate::timeline::resolve_resource(
            &self.store,
            self.domain.weak_table(),
            reader.as_ref(),
            thread_id,
            resource_id,
        )
        .await;
        let result = match resolved {
            Ok((resources, reference)) => resources
                .read_range(&reference, offset, max_bytes as usize)
                .await
                .map_err(crate::timeline::resource_read_error),
            Err(error) => Err(error),
        };
        if let Some(reader) = reader {
            reader.close().await;
        }
        result
    }

    /// Opens a product conversation and first runs storage maintenance for saved history when
    /// needed. This can upgrade an existing database without starting Thread execution.
    pub(in crate::studio::runtime) async fn open_conversation_feed_with_maintenance(
        &self,
        thread_id: &str,
        initial_limit: u32,
    ) -> Result<ConversationFeed> {
        let thread = self.canonical().read_authorized_thread(thread_id)?;
        self.open_conversation_feed_for(&thread, initial_limit, true)
            .await
    }

    /// Opens a conversation feed whose timeline reads committed SQLite rows.
    pub(in crate::studio::runtime) async fn open_conversation_feed(
        &self,
        thread_id: &str,
        initial_limit: u32,
    ) -> Result<ConversationFeed> {
        let thread = self.canonical().read_authorized_thread(thread_id)?;
        self.open_conversation_feed_for(&thread, initial_limit, false)
            .await
    }

    async fn open_conversation_feed_for(
        &self,
        thread: &crate::Thread,
        initial_limit: u32,
        prepare_saved_history: bool,
    ) -> Result<ConversationFeed> {
        let thread_id = thread.id.as_str();
        let slot = self.observations.observation_slot(thread_id)?;
        let mut source_rx = slot.subscribe_source();
        let source = self
            .observations
            .ready_source(thread_id, &mut source_rx)
            .await?;
        let (reader, initial_meta) = if let Some(source) = source {
            (
                self.store.open_committed_history_reader(thread_id).await?,
                (*source
                    .latest_meta()
                    .expect("published observation metadata"))
                .clone(),
            )
        } else {
            if prepare_saved_history {
                self.store.prepare_conversation_history(thread_id).await?;
            }
            let reader = self.store.open_committed_history_reader(thread_id).await?;
            match self.build_cold_session_meta(thread, Some(&reader)).await {
                Ok(meta) => (reader, meta),
                Err(error) => {
                    reader.close().await;
                    return Err(error);
                }
            }
        };
        let feed = crate::timeline::open_conversation_feed(
            self.store.clone(),
            thread_id,
            reader,
            source_rx,
            initial_meta,
            initial_limit.max(1),
            self.domain.weak_table().clone(),
        )
        .await?;
        slot.register_feed(feed.close_handle());
        Ok(feed)
    }

    /// Reads the prepared observation's metadata, or saved pause information when not running.
    pub(in crate::studio::runtime) async fn thread_session_meta(
        &self,
        thread_id: &str,
    ) -> Result<SessionMetaSnapshot> {
        let thread = self.canonical().read_authorized_thread(thread_id)?;
        let slot = self.observations.observation_slot(thread_id)?;
        let mut source_rx = slot.subscribe_source();
        if let Some(source) = self
            .observations
            .ready_source(thread_id, &mut source_rx)
            .await?
        {
            return Ok((*source
                .latest_meta()
                .expect("published observation metadata"))
            .clone());
        }
        let reader = match self.store.open_history_reader(thread_id).await {
            Ok(reader) => Some(reader),
            Err(error)
                if error
                    .downcast_ref::<crate::StudioError>()
                    .is_some_and(|error| error.code == crate::StudioErrorCode::NotFound) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        let snapshot = self.build_cold_session_meta(&thread, reader.as_ref()).await;
        if let Some(reader) = reader {
            reader.close().await;
        }
        if let Some(source) = self
            .observations
            .ready_source(thread_id, &mut source_rx)
            .await?
        {
            return Ok((*source
                .latest_meta()
                .expect("published observation metadata"))
            .clone());
        }
        snapshot
    }

    async fn build_cold_session_meta(
        &self,
        thread: &crate::Thread,
        reader: Option<&HistoryReader>,
    ) -> Result<SessionMetaSnapshot> {
        self.canonical()
            .cold_session_meta(
                thread,
                reader,
                &self.config,
                &self.statistics,
                self.store.load_current_read_only(thread),
                crate::studio::producer_migration::prepare_plan_current,
            )
            .await
    }
}

impl StudioRuntime {
    /// Read a committed visible resource or an owned attachment without opening a feed.
    pub async fn read_resource_window(
        &self,
        thread_id: &str,
        resource_id: &str,
        offset: u64,
        max_bytes: u32,
    ) -> std::result::Result<pl_studio_storage::resource_store::ResourceWindow, crate::StudioError>
    {
        self.session_commands
            .reads
            .read_resource_window(thread_id, resource_id, offset, max_bytes)
            .await
    }

    /// Opens a product conversation and first runs storage maintenance for saved history when
    /// needed. This can upgrade an existing database without starting Thread execution.
    pub async fn open_conversation_feed_with_maintenance(
        &self,
        thread_id: &str,
        initial_limit: u32,
    ) -> Result<ConversationFeed> {
        self.session_commands
            .reads
            .open_conversation_feed_with_maintenance(thread_id, initial_limit)
            .await
    }

    /// Opens a conversation feed whose timeline reads committed SQLite rows.
    pub async fn open_conversation_feed(
        &self,
        thread_id: &str,
        initial_limit: u32,
    ) -> Result<ConversationFeed> {
        self.session_commands
            .reads
            .open_conversation_feed(thread_id, initial_limit)
            .await
    }

    /// Reads the prepared observation's metadata, or saved pause information when not running.
    pub async fn thread_session_meta(&self, thread_id: &str) -> Result<SessionMetaSnapshot> {
        self.session_commands
            .reads
            .thread_session_meta(thread_id)
            .await
    }
}
