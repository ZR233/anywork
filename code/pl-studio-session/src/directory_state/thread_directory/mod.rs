//! 会话/成员目录：有界查询、metadata 观察与产品事件水位。
//! 索引归属 `index`，成员运行态归属 `agent_directory`，耐久命令归属 `commands`，
//! ACP 标题优先级归属 `acp_titles`。
//!
//! 目录身份是 typed 四元组（SessionId/AgentId/parent AgentId/ThreadId）；查询只
//! 从本 owner 的提交切面投影 [`SessionDirectoryRow`]，不从 Native 执行快照反推
//! 成员归属。会话级事实（标题、排序时间、归档、Mode、工作区、分发设置）唯一归属
//! 会话记录；成员关系唯一归属成员记录的 `parent_agent_id`。

use anyhow::{Context, Result};
use pl_studio_protocol::{
    ResourceStamp, StudioError, StudioErrorCode, ThreadDirectoryFrame, ThreadDirectoryQuery,
    ThreadDirectoryWindow, ThreadMetadataFrame,
};
use pl_studio_protocol::{SessionDirectoryRow, ThreadStatus};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::watch;

use crate::records::{
    AcpDirectoryTitle, AcpPeerTitle, AcpTitleLabel, AgentDirectoryRecord, SessionDirectoryRecord,
    row_projection, thread_projection,
};
use pl_studio_protocol::{
    StudioAgentActivity, StudioAgentDirectoryData, StudioAgentDirectoryEntry,
    StudioAgentDirectoryState, StudioThreadDirectoryData, StudioThreadDirectoryDelta,
    StudioThreadDirectoryPage, StudioThreadDirectoryPageData, StudioThreadDirectoryState,
};
use pl_studio_storage::studio_store::directory::{
    DirectoryDelta, ThreadDirectoryCursor, WorkspaceDirectoryCursor,
};

use super::StudioDirectoryState;
use membership_watch::{KeyedWatch, WatchLease};
use pl_bus::{Signal, Subscription};

mod membership_watch;

pl_bus::channel_family!(THREAD_METADATA: String => (), Signal);
pl_bus::channel_family!(SESSION_COST_DIRECTORY: String => (), Signal);
// Fixed-window directory demand is one global scope: every registration re-reads its own
// query/window cut after the wake, so the wake itself carries no key or payload.
pl_bus::channel_family!(pub(super) THREAD_WINDOW: () => (), Signal);

const THREAD_DIRECTORY_RESOURCE_KEY: &str = "thread-directory";

mod acp_activity;
mod acp_titles;
mod agent_directory;
mod commands;
mod desktop_activity;
mod index;

use agent_directory::cold_native_activity;
use commands::*;
pub(super) use index::ThreadDirectoryIndex;
use index::*;
pub use index::{AcpRemoteSessionConflict, NativeAgentObservation};

/// RAII atomic claim for `(account_id, acp_session_id) -> thread_id` in [`StudioDirectoryState`].
///
/// Dropping this claim before directory commit promotes the slot to `Bound` releases only the
/// matching `Reserved` entry (leaving committed `Bound` bindings untouched).
pub struct AcpRemoteSessionClaim {
    thread_index: Arc<Mutex<ThreadDirectoryIndex>>,
    account_id: String,
    acp_session_id: String,
    thread_id: String,
    claim_id: Option<u64>,
}

impl std::fmt::Debug for AcpRemoteSessionClaim {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AcpRemoteSessionClaim")
            .field("account_id", &self.account_id)
            .field("acp_session_id", &self.acp_session_id)
            .field("thread_id", &self.thread_id)
            .field("claim_id", &self.claim_id)
            .finish()
    }
}

impl Drop for AcpRemoteSessionClaim {
    fn drop(&mut self) {
        let Some(claim_id) = self.claim_id.take() else {
            return;
        };
        let mut index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (self.account_id.clone(), self.acp_session_id.clone());
        if matches!(
            index.acp_remote_sessions.get(&key),
            Some(index::AcpRemoteSessionBinding::Reserved {
                thread_id,
                claim_id: current_claim_id,
            }) if *thread_id == self.thread_id && *current_claim_id == claim_id
        ) {
            index.acp_remote_sessions.remove(&key);
        }
    }
}

/// A single-session RAM cut. Deleted has no fabricated deletion revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionCostDirectorySample {
    Unknown,
    Deleted,
    Present(SessionCostDirectoryState),
}

impl SessionCostDirectorySample {
    /// Accessors allow consumers to use the inferred return type without exporting this module.
    pub fn present(&self) -> Option<&SessionCostDirectoryState> {
        match self {
            Self::Present(state) => Some(state),
            Self::Unknown | Self::Deleted => None,
        }
    }

    #[cfg(test)]
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }

    pub fn is_deleted(&self) -> bool {
        matches!(self, Self::Deleted)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCostDirectoryState {
    pub session_id: pl_protocol::SessionId,
    pub workspace_id: String,
    pub archived: bool,
    pub root_agent_id: String,
    pub root: Option<SessionCostRootIdentity>,
    pub generation: std::num::NonZeroU64,
}

/// Identity and root qualification only, never activity/status/title watermarks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCostRootIdentity {
    pub session_id: String,
    pub agent_id: String,
    pub thread_id: String,
    pub parent_agent_id: Option<String>,
}

#[cfg(test)]
pub(super) mod tests;

#[cfg(any(test, feature = "test-support"))]
mod test_support;

/// A demand-scoped wakeup registration, not a metadata/version source.
pub struct ChildMembershipSignal {
    receiver: Option<watch::Receiver<()>>,
    index: Weak<Mutex<ThreadDirectoryIndex>>,
    registration: WatchLease<String>,
}

impl ChildMembershipSignal {
    pub fn receiver(&mut self) -> &mut watch::Receiver<()> {
        self.receiver
            .as_mut()
            .expect("live child membership registration")
    }
}

impl Drop for ChildMembershipSignal {
    fn drop(&mut self) {
        self.receiver.take();
        if let Some(index) = self.index.upgrade() {
            index
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .child_membership_signals
                .reclaim(&self.registration);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirectoryReadMetrics {
    scanned: usize,
    materialized: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct WorkspaceReadMetrics {
    visited: usize,
    scanned: usize,
}

#[derive(Debug)]
struct DirectoryRead {
    query: ThreadDirectoryQuery,
    window: ThreadDirectoryWindow,
    stamp: ResourceStamp,
    rows: Vec<SessionDirectoryRow>,
    next_cursor: Option<String>,
    updated_at: i64,
}

impl DirectoryRead {
    fn into_page(self) -> Result<StudioThreadDirectoryPage> {
        let page = StudioThreadDirectoryPage {
            state: pl_studio_protocol::ObservedResource::ready(
                self.stamp.revision,
                self.updated_at,
                StudioThreadDirectoryPageData {
                    rows: self.rows,
                    next_cursor: self.next_cursor,
                },
            ),
        };
        StudioDirectoryState::check_frame_size(&page)?;
        Ok(page)
    }

    fn into_frame(self) -> ThreadDirectoryFrame {
        ThreadDirectoryFrame {
            query: self.query,
            window: self.window,
            stamp: self.stamp,
            thread_ids: self.rows.into_iter().map(|row| row.thread_id).collect(),
            workspace_ids: Vec::new(),
            next_cursor: self.next_cursor,
            desktop_activity: None,
        }
    }
}

impl StudioDirectoryState {
    pub fn subscribe_child_membership(&self, session_id: &str) -> ChildMembershipSignal {
        let (receiver, registration) = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .child_membership_signals
            .subscribe(session_id.to_owned());
        ChildMembershipSignal {
            receiver: Some(receiver),
            index: Arc::downgrade(&self.thread_index),
            registration,
        }
    }

    pub fn subscribe_thread_metadata(&self, thread_id: &str) -> Subscription<(), Signal> {
        // Register under the same lock used to test demand and materialize member rows.
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index
            .updates
            .subscribe(THREAD_METADATA.at(thread_id.to_owned()))
            .expect("directory owns the signal bus")
    }

    pub fn subscribe_session_cost_directory(
        &self,
        session_id: &pl_protocol::SessionId,
    ) -> Subscription<(), Signal> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index
            .updates
            .subscribe(SESSION_COST_DIRECTORY.at(session_id.to_string()))
            .expect("directory owns the signal bus")
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn has_session_cost_directory_subscribers(
        &self,
        session_id: &pl_protocol::SessionId,
    ) -> bool {
        self.directory_updates
            .has_subscribers(&SESSION_COST_DIRECTORY.at(session_id.to_string()))
    }

    pub async fn read_thread_directory(&self) -> Result<StudioThreadDirectoryState> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(StudioThreadDirectoryState {
            state: self.resource(
                &self.revisions.thread,
                StudioThreadDirectoryData {
                    rows: index.sorted_active_root_rows(),
                },
            ),
        })
    }

    pub fn read_threads_window(
        &self,
        query: &ThreadDirectoryQuery,
        window: &ThreadDirectoryWindow,
        owner_epoch: &str,
    ) -> Result<ThreadDirectoryFrame> {
        if query.filter == pl_studio_protocol::ThreadDirectoryFilter::DesktopActivity {
            return self.read_desktop_activity(query, window, owner_epoch);
        }
        if query.group_by_workspace {
            let query = query.clone().normalized()?;
            window.validate()?;
            let cursor = window
                .before
                .as_deref()
                .map(|value| {
                    WorkspaceDirectoryCursor::decode(value).ok_or_else(|| {
                        StudioError::invalid_argument("Invalid workspace page boundary")
                    })
                })
                .transpose()?;
            let lock_wait_started = std::time::Instant::now();
            let index = self
                .thread_index
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let lock_acquired = std::time::Instant::now();
            let (workspace_ids, next_cursor, metrics) =
                index.matching_workspaces(&query, cursor.as_ref(), window.limit as usize);
            let frame = ThreadDirectoryFrame {
                query,
                window: window.clone(),
                stamp: self.thread_stamp(owner_epoch),
                thread_ids: Vec::new(),
                workspace_ids,
                next_cursor,
                desktop_activity: None,
            };
            drop(index);
            tracing::trace!(target: "studio_directory_profile",
                visited_workspaces = metrics.visited,
                scanned = metrics.scanned,
                materialized = 0,
                matched_workspaces = frame.workspace_ids.len(),
                lock_wait_micros = lock_acquired.duration_since(lock_wait_started).as_micros() as u64,
                lock_held_micros = lock_acquired.elapsed().as_micros() as u64,
                "read workspace directory window");
            Self::check_frame_size(&frame)?;
            return Ok(frame);
        }
        let frame = self
            .read_threads_window_inner(query, window, owner_epoch)?
            .into_frame();
        Self::check_frame_size(&frame)?;
        Ok(frame)
    }

    pub fn read_thread_metadata(
        &self,
        thread_id: &str,
        owner_epoch: &str,
    ) -> Result<ThreadMetadataFrame> {
        let frame = {
            let index = self
                .thread_index
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let facts = index.directory_facts(thread_id);
            ThreadMetadataFrame {
                thread_id: thread_id.to_owned(),
                root_thread_id: facts.and_then(|(session, _)| {
                    index
                        .root_thread_id(&session.session_id)
                        .map(ToOwned::to_owned)
                }),
                stamp: self.thread_stamp(owner_epoch),
                row: facts.map(|(session, agent)| index.projected_row(session, agent)),
            }
        };
        Self::check_frame_size(&frame)?;
        Ok(frame)
    }

    pub(super) fn thread_stamp(&self, owner_epoch: &str) -> ResourceStamp {
        ResourceStamp {
            resource_key: THREAD_DIRECTORY_RESOURCE_KEY.into(),
            owner_epoch: owner_epoch.into(),
            revision: self.revision(&self.revisions.thread).0,
        }
    }

    pub(super) fn check_frame_size(frame: &impl serde::Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(frame)?;
        if bytes.len() > ThreadDirectoryWindow::MAX_FRAME_BYTES {
            return Err(StudioError::new(
                StudioErrorCode::Overloaded,
                "Directory frame exceeds the 256 KiB delivery limit",
                false,
            )
            .into());
        }
        Ok(())
    }

    /// One-shot filtered query entry backed by the RAM query slice.
    pub async fn query_threads(
        &self,
        query: &ThreadDirectoryQuery,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<StudioThreadDirectoryPage> {
        if query.group_by_workspace {
            return Err(StudioError::invalid_argument(
                "Workspace groups require a directory window",
            )
            .into());
        }
        let limit = limit.clamp(1, ThreadDirectoryWindow::MAX_LIMIT as usize) as u32;
        let read = self.read_threads_window_inner(
            query,
            &ThreadDirectoryWindow {
                before: cursor.map(str::to_owned),
                limit,
            },
            "",
        )?;
        read.into_page()
    }

    pub fn subscribe_thread_window(&self) -> Subscription<(), Signal> {
        // Register under the same lock the publishers hold through revision and dispatch.
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index
            .updates
            .subscribe(THREAD_WINDOW.at(()))
            .expect("directory owns the signal bus")
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn has_thread_window_subscribers(&self) -> bool {
        self.directory_updates
            .has_subscribers(&THREAD_WINDOW.at(()))
    }

    /// Caller holds thread_index through mutation, watermark capture and window wakeup.
    pub(super) fn emit_thread_delta_locked(
        &self,
        _index: &ThreadDirectoryIndex,
        upserted: Vec<SessionDirectoryRow>,
        removed: Vec<String>,
    ) -> StudioThreadDirectoryDelta {
        self.bump(&self.revisions.thread);
        let (revision, updated_at) = self.revision(&self.revisions.thread);
        let delta = StudioThreadDirectoryDelta {
            revision,
            updated_at,
            upserted,
            removed,
        };
        // Dispatch stays inside the caller's index lock: revision and wake publish as one cut.
        let _ = self.directory_updates.notify(THREAD_WINDOW.at(()));
        delta
    }

    /// Records the acceptance of a user message as a directory fact.
    ///
    /// Called only after the runtime successfully admitted a user input (queued inputs count;
    /// rejected submissions never reach this point). The timestamp never regresses, and a missing
    /// or archived entry is not reinserted. Persistence rides the same write-behind directory
    /// queue as runtime patches; a later model/storage failure cannot undo the recorded fact.
    pub fn record_user_message(&self, thread_id: &str, accepted_at: i64) {
        let mut index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((mut session, agent)) = index
            .directory_facts(thread_id)
            .map(|(session, agent)| (session.clone(), agent.clone()))
        else {
            return;
        };
        if session.archived {
            return;
        }
        let previous = session.clone();
        session.last_user_message_at = Some(
            session
                .last_user_message_at
                .map_or(accepted_at, |existing| existing.max(accepted_at)),
        );
        session.updated_at = session.updated_at.max(accepted_at);
        if session == previous {
            return;
        }
        index.insert_session(session.clone());
        self.writer.record_directory(DirectoryDelta {
            session_upserts: vec![session.clone()],
            ..Default::default()
        });
        let row = row_projection(&session, &agent);
        self.emit_thread_delta_locked(&index, vec![row], Vec::new());
    }

    /// Reads the current metadata summary without activating a cold Thread.
    pub fn thread_snapshot(&self, thread_id: &str) -> Result<Option<pl_studio_protocol::Thread>> {
        self.thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .thread_snapshot(thread_id)
    }

    /// 纯读目录提交切面；不激活成员，也不读取 Native history/snapshot。
    pub fn agent_execution_identity(
        &self,
        thread_id: &str,
    ) -> Option<(
        pl_studio_protocol::AgentThreadIdentity,
        pl_studio_protocol::AgentBinding,
        Option<crate::ThreadId>,
    )> {
        self.thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .execution_identity(thread_id)
    }

    /// Resolve a product member without activating Native resources or reading history.
    pub fn member_identity(
        &self,
        session: &crate::SessionId,
        agent: &pl_studio_protocol::AgentId,
    ) -> Option<pl_studio_protocol::AgentThreadIdentity> {
        self.member_execution(session, agent)
            .map(|(identity, _)| identity)
    }

    /// Resolve the address and its frozen execution kind under one directory cut.
    pub fn member_execution(
        &self,
        session: &crate::SessionId,
        agent: &pl_studio_protocol::AgentId,
    ) -> Option<(
        pl_studio_protocol::AgentThreadIdentity,
        pl_studio_protocol::AgentBackendKind,
    )> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let member = index
            .sessions
            .get(session.as_str())?
            .agents
            .get(agent.as_str())?;
        index
            .execution_identity(&member.thread_id)
            .map(|(identity, binding, _)| (identity, binding.backend()))
    }

    /// 当前摘要中一个 Thread 的会话/成员事实快照（目录 owner 提交切面）。
    pub fn directory_facts(
        &self,
        thread_id: &str,
    ) -> Option<(SessionDirectoryRecord, AgentDirectoryRecord)> {
        self.thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .directory_facts(thread_id)
            .map(|(session, agent)| (session.clone(), agent.clone()))
    }

    /// Resolve a bounded set against one directory commit, preserving its input order.
    pub fn directory_facts_batch(
        &self,
        ids: &[&str],
    ) -> Vec<Option<(SessionDirectoryRecord, AgentDirectoryRecord)>> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ids.iter()
            .map(|id| {
                index
                    .directory_facts(id)
                    .map(|(session, agent)| (session.clone(), agent.clone()))
            })
            .collect()
    }

    /// Atomically reserves or validates `(account_id, acp_session_id) -> thread_id` in the
    /// directory owner before async ACP open/prepare starts.
    ///
    /// - Existing `Bound` entry for the SAME `thread_id` succeeds (cold/hot thread recovery).
    /// - Any `Bound` or in-flight `Reserved` entry owned by another thread fails with `Conflict`.
    /// - Unbound `(account_id, acp_session_id)` is atomically marked `Reserved` until promoted to
    ///   `Bound` by directory commit or automatically released when the returned claim is dropped.
    pub fn reserve_acp_remote_session(
        &self,
        account_id: &str,
        acp_session_id: &str,
        thread_id: &str,
    ) -> std::result::Result<AcpRemoteSessionClaim, StudioError> {
        let mut index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (account_id.to_owned(), acp_session_id.to_owned());
        match index.acp_remote_sessions.get(&key) {
            Some(index::AcpRemoteSessionBinding::Bound {
                thread_id: existing,
            }) if existing == thread_id => Ok(AcpRemoteSessionClaim {
                thread_index: Arc::clone(&self.thread_index),
                account_id: key.0,
                acp_session_id: key.1,
                thread_id: thread_id.to_owned(),
                claim_id: None,
            }),
            Some(index::AcpRemoteSessionBinding::Bound { .. })
            | Some(index::AcpRemoteSessionBinding::Reserved { .. }) => Err(StudioError::new(
                StudioErrorCode::Conflict,
                "External ACP session is already bound or being opened by another Studio thread",
                false,
            )),
            None => {
                index.acp_claim_seq = index.acp_claim_seq.wrapping_add(1);
                let claim_id = index.acp_claim_seq;
                index.acp_remote_sessions.insert(
                    key.clone(),
                    index::AcpRemoteSessionBinding::Reserved {
                        thread_id: thread_id.to_owned(),
                        claim_id,
                    },
                );
                Ok(AcpRemoteSessionClaim {
                    thread_index: Arc::clone(&self.thread_index),
                    account_id: key.0,
                    acp_session_id: key.1,
                    thread_id: thread_id.to_owned(),
                    claim_id: Some(claim_id),
                })
            }
        }
    }

    /// Returns all remote `acp_session_id`s currently reserved or bound under `account_id`.
    pub fn bound_acp_session_ids(&self, account_id: &str) -> std::collections::BTreeSet<String> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index
            .acp_remote_sessions
            .keys()
            .filter(|(account, _)| account == account_id)
            .map(|(_, session_id)| session_id.clone())
            .collect()
    }

    /// Finds an existing or reserved Studio thread for `(account_id, acp_session_id)` in O(1).
    pub fn find_acp_thread_for_remote_session(
        &self,
        account_id: &str,
        acp_session_id: &str,
    ) -> Option<String> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index
            .acp_remote_sessions
            .get(&(account_id.to_owned(), acp_session_id.to_owned()))
            .map(|binding| binding.thread_id().to_owned())
    }

    /// Returns duplicate ACP remote session conflicts observed when loading legacy catalogs.
    pub fn acp_remote_session_conflicts(&self) -> Vec<AcpRemoteSessionConflict> {
        self.thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .acp_remote_conflicts
            .clone()
    }

    /// Session eligibility and its checked per-session generation, independent of activity.
    /// Register the session signal before this read. The cut is scoped to this Owner epoch;
    /// SQL readers must recheck it after I/O and never compare generations across Owners.
    pub fn session_cost_directory_sample(
        &self,
        session_id: &pl_protocol::SessionId,
    ) -> std::result::Result<SessionCostDirectorySample, StudioError> {
        self.thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session_cost_directory_sample(session_id)
    }

    pub(crate) fn explicit_close_status(&self, agent_id: &str) -> Option<ThreadStatus> {
        self.thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .explicitly_closed
            .get(agent_id)
            .copied()
            .flatten()
    }

    pub fn directory_member(
        &self,
        thread_id: &str,
    ) -> Result<Option<crate::records::DirectoryMember>> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index
            .directory_facts(thread_id)
            .map(|(session, agent)| {
                crate::records::DirectoryMember::resolve(session.clone(), agent.clone(), |id| {
                    index
                        .sessions
                        .get(&session.session_id)?
                        .agents
                        .get(id)
                        .cloned()
                })
            })
            .transpose()
    }

    pub fn members_for_root(
        &self,
        root_thread_id: &str,
    ) -> Result<Vec<crate::records::DirectoryMember>> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = index
            .thread_to_session
            .get(root_thread_id)
            .and_then(|id| index.sessions.get(id))
            .filter(|entry| {
                entry
                    .root_agent()
                    .is_some_and(|root| root.thread_id == root_thread_id)
            })
        else {
            return Ok(Vec::new());
        };
        entry
            .agents
            .values()
            .map(|agent| {
                crate::records::DirectoryMember::resolve(
                    entry.session.clone(),
                    agent.clone(),
                    |id| entry.agents.get(id).cloned(),
                )
            })
            .collect()
    }
}

impl StudioDirectoryState {
    fn read_threads_window_inner(
        &self,
        query: &ThreadDirectoryQuery,
        window: &ThreadDirectoryWindow,
        owner_epoch: &str,
    ) -> Result<DirectoryRead> {
        let query = query.clone().normalized()?;
        window.validate()?;
        let before = window
            .before
            .as_deref()
            .map(|cursor| {
                ThreadDirectoryCursor::decode(cursor)
                    .ok_or_else(|| StudioError::invalid_argument("Invalid directory cursor"))
            })
            .transpose()?;
        let lock_wait_started = std::time::Instant::now();
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let lock_acquired = std::time::Instant::now();
        let (rows, next_cursor, metrics) =
            index.query(&query, before.as_ref(), window.limit as usize);
        let (revision, updated_at) = self.revision(&self.revisions.thread);
        drop(index);
        let lock_wait_micros =
            u64::try_from(lock_acquired.duration_since(lock_wait_started).as_micros())
                .unwrap_or(u64::MAX);
        let lock_held_micros =
            u64::try_from(lock_acquired.elapsed().as_micros()).unwrap_or(u64::MAX);
        tracing::trace!(
            scanned = metrics.scanned,
            materialized = metrics.materialized,
            lock_wait_micros,
            lock_held_micros,
            "read thread directory window"
        );
        Ok(DirectoryRead {
            query,
            window: window.clone(),
            stamp: ResourceStamp {
                resource_key: THREAD_DIRECTORY_RESOURCE_KEY.into(),
                owner_epoch: owner_epoch.into(),
                revision,
            },
            rows,
            next_cursor,
            updated_at,
        })
    }
}

#[cfg(test)]
mod acp_remote_claim_tests {
    use super::*;
    use crate::directory_state::thread_directory::tests::fixture;
    use pl_studio_protocol::{AcpSessionReference, AgentBackend};

    #[tokio::test]
    async fn atomic_acp_remote_claim_prevents_concurrent_race_and_releases_on_drop() {
        let (_dir, state) = fixture(vec![], vec![]).await.expect("fixture");

        // First claim atomically reserves `(acct-1, remote-1)` for `thread-1`.
        let claim = state
            .reserve_acp_remote_session("acct-1", "remote-1", "thread-1")
            .expect("initial claim");
        assert_eq!(
            state
                .find_acp_thread_for_remote_session("acct-1", "remote-1")
                .as_deref(),
            Some("thread-1")
        );
        assert!(state.bound_acp_session_ids("acct-1").contains("remote-1"));

        // Concurrent claim from another thread fails with Conflict.
        let conflict = state
            .reserve_acp_remote_session("acct-1", "remote-1", "thread-2")
            .expect_err("concurrent claim must conflict");
        assert_eq!(conflict.code, StudioErrorCode::Conflict);

        // Different account with identical remote session ID does not collide.
        let other_account_claim = state
            .reserve_acp_remote_session("acct-2", "remote-1", "thread-other")
            .expect("cross-account same remote id");
        drop(other_account_claim);

        // Dropping an uncommitted claim releases the reservation so a retry succeeds.
        drop(claim);
        assert!(
            state
                .find_acp_thread_for_remote_session("acct-1", "remote-1")
                .is_none()
        );
        let retry_claim = state
            .reserve_acp_remote_session("acct-1", "remote-1", "thread-2")
            .expect("retry after failed open");

        // Committing the directory record promotes Reserved -> Bound; dropping claim keeps Bound.
        let s = SessionDirectoryRecord {
            session_id: "sess-2".into(),
            workspace_id: "ws-1".into(),
            workspace_path: "/tmp".into(),
            root_agent_id: "agent-2".into(),
            title: "ACP".into(),
            acp_title: Some(AcpDirectoryTitle {
                label: AcpTitleLabel::Legacy,
                peer: None,
            }),
            native_mode: Default::default(),
            delegation_mode: Default::default(),
            delegation_preference: Default::default(),
            workspace_mode: Default::default(),
            archived: false,
            last_user_message_at: None,
            created_at: 10,
            updated_at: 10,
        };
        let a = AgentDirectoryRecord {
            session_id: "sess-2".into(),
            agent_id: "agent-2".into(),
            parent_agent_id: None,
            thread_id: "thread-2".into(),
            role: "root".into(),
            title: None,
            backend: AgentBackend::Acp {
                reference: AcpSessionReference {
                    account_id: "acct-1".into(),
                    acp_session_id: "remote-1".into(),
                    cwd: "/tmp".into(),
                },
            },
            explicitly_closed: false,
            created_at: 10,
            updated_at: 10,
        };
        state
            .commit_directory(DirectoryDelta {
                session_upserts: vec![s],
                agent_upserts: vec![a],
                ..Default::default()
            })
            .await
            .expect("commit");
        drop(retry_claim);

        // Existing bound thread can re-validate its own binding; another thread is still rejected.
        state
            .reserve_acp_remote_session("acct-1", "remote-1", "thread-2")
            .expect("same-thread recovery");
        assert_eq!(
            state
                .reserve_acp_remote_session("acct-1", "remote-1", "thread-3")
                .expect_err("bound session must reject other thread")
                .code,
            StudioErrorCode::Conflict
        );

        // Deleting the thread releases the bound remote session.
        state
            .commit_directory(DirectoryDelta {
                thread_deletions: vec!["thread-2".into()],
                ..Default::default()
            })
            .await
            .expect("delete");
        assert!(
            state
                .find_acp_thread_for_remote_session("acct-1", "remote-1")
                .is_none()
        );
        state.writer.shutdown().await.expect("shutdown");
    }
}
