//! Cross-session reads behind leases of the canonical owners.
//!
//! A caller outside the desktop's own entry point used to borrow the whole
//! [`StudioRuntime`] to list, locate and read other sessions, which also handed it the command
//! host. This owner holds the existing directory, store, recovery, observation and configuration
//! handles plus a weak session table, so a reader gets the product reads it performs and nothing
//! else. It keeps no state of its own, never holds a `StudioRuntime` or a `SessionTable`, and
//! never materializes a session: an absent owner stays absent.
//!
//! Conversation feed, History, protocol Thread and resident ACP reads keep their topic modules;
//! each `impl SessionReadOwner` block there is part of this surface. The desktop's
//! `StudioRuntime` entry points delegate to the same implementation.

use anyhow::Result;

use crate::config::ConfigRuntime;
use crate::session::{SessionRuntime, WeakSessionTable};
use crate::studio::runtime::StatisticsService;
use crate::studio::runtime::session_entry::locate_session;
use crate::studio::session_runtime::native_delivery::ConversationSource;
use crate::studio::{StudioDirectoryState, StudioRecoveryRegistry, StudioStore};
use crate::{StudioThreadDirectoryPage, ThreadDirectoryQuery};
use pl_studio_storage::resource_store::FileResourceStore;

/// Immutable leases of the existing read owners; never holds a `StudioRuntime` or `SessionTable`.
pub(crate) struct SessionReadOwner {
    pub(in crate::studio::runtime) directory: StudioDirectoryState,
    pub(in crate::studio::runtime) store: StudioStore,
    pub(in crate::studio::runtime) sessions: WeakSessionTable,
    pub(in crate::studio::runtime) recovery: StudioRecoveryRegistry,
    pub(in crate::studio::runtime) observations: ConversationSource,
    pub(in crate::studio::runtime) config: ConfigRuntime,
    pub(in crate::studio::runtime) statistics: StatisticsService,
}

impl SessionReadOwner {
    /// Pages the canonical in-memory Thread directory across every local project.
    pub(crate) async fn query_threads(
        &self,
        query: &ThreadDirectoryQuery,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<StudioThreadDirectoryPage> {
        self.directory.query_threads(query, cursor, limit).await
    }

    /// Returns an already resident session owner; a cold session is not materialized.
    pub(crate) fn session_of(&self, thread_id: &str) -> Option<SessionRuntime> {
        let sessions = self.sessions.upgrade()?;
        locate_session(&sessions, &self.directory, thread_id)
    }

    /// Read admission of one directory member, shared with the desktop's own reads.
    pub(crate) fn ensure_member_read_access(
        &self,
        thread_id: &str,
        workspace_id: &str,
    ) -> Result<()> {
        self.recovery
            .ensure_member_read_access(thread_id, workspace_id)
    }

    /// Read admission of a protocol Thread, shared with the desktop's own reads.
    pub(in crate::studio::runtime) fn check_thread_read_access(
        &self,
        thread: &crate::Thread,
    ) -> Result<()> {
        self.recovery.ensure_thread_read_access(thread)
    }

    pub(crate) fn session_resources(&self, thread_id: &str) -> Result<FileResourceStore> {
        self.store.session_resources(thread_id)
    }
}
