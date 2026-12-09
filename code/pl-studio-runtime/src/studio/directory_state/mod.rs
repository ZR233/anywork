//! Studio 项目、会话、成员目录与子会话交互的已提交状态。
//!
//! Project 目录基线装载与应用在 `project`，Thread 当前摘要、有序 ID 索引
//! 与目录事实提交在 `thread_directory` 的 index / agent_directory / commands /
//! acp_titles 子模块。域内观察在提交状态和修订后收到通知。

mod child_interactions;
mod project;
#[cfg(test)]
mod snapshots_tests;
mod thread_directory;

use crate::studio::runtime::latest_observation::LatestObservation;
use crate::studio::runtime::latest_observation::validate_scope;
use pl_lifecycle::CancellationToken;
use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicI64, AtomicU64, Ordering},
};

use crate::ObservedResource;
use tokio::sync::Mutex;

use super::StudioStore;
use super::ids::unix_seconds;
use super::storage::write_behind::ThreadWriteBehindWriter;
pub(in crate::studio) use thread_directory::NativeAgentObservation;

/// Studio 低频产品状态 owner 与事件通道。
///
/// 启动时以 `workspaces.toml` 建立 Project 小集合基线；运行期间 Project、Thread 与
/// Agent 目录快照都由内存增量提交维护。所有 `read_*` 都是纯查询，活动事件不得
/// 回读数据库覆盖当前事实。Thread 目录在启动时从已加载的 Catalog 建立唯一摘要集合，
/// `thread_index` 同步维护全部摘要、有序 ID 和查询所需的 Project 搜索投影；
/// SQLite `thread`/`project` 表只是 write-behind 镜像，运行期不作为第二读事实源。
///
#[derive(Clone)]
pub struct StudioDirectoryState {
    store: StudioStore,
    writer: ThreadWriteBehindWriter,
    revisions: Arc<ProductStateRevisions>,
    project_updates: Arc<tokio::sync::watch::Sender<()>>,
    directory_updates: pl_bus::Bus,
    thread_window_updates: Arc<tokio::sync::watch::Sender<()>>,
    project_snapshot: Arc<std::sync::Mutex<Vec<crate::WorkspaceRecord>>>,
    /// 唯一当前目录摘要；锁顺序为 index → child projection / writer。
    /// 不跨 I/O 或 await；持久化批次不反写已提交的较新摘要。
    /// 其他快照 owner 同样持有自身同步锁直至 修订提交及通知 完成；
    /// Project 快照锁不与 index 同时持有。所有同步锁统一保留中毒后的 owner。
    thread_index: Arc<std::sync::Mutex<thread_directory::ThreadDirectoryIndex>>,
    /// Serialize durable commands only. Queries and hot writers never acquire this lock.
    directory_commands: Arc<Mutex<()>>,
    child_interactions: Arc<std::sync::Mutex<ChildInteractionsProjection>>,
}

#[derive(Default)]
struct ProductStateRevisions {
    project: DomainRevision,
    thread: DomainRevision,
    agent: DomainRevision,
}

#[derive(Default)]
struct ChildInteractionsProjection {
    hosts: BTreeMap<String, ChildInteractionsHost>,
    members: BTreeMap<String, ChildInteractionsMember>,
}

#[derive(Default)]
struct ChildInteractionsHost {
    revision: u64,
    updated_at: i64,
    children: BTreeMap<String, Vec<crate::ChildInteractionSummary>>,
}

struct ChildInteractionsMember {
    host_thread_id: String,
    commit_sequence: Option<u64>,
    active: bool,
}

#[derive(Default)]
struct DomainRevision {
    revision: AtomicU64,
    updated_at: AtomicI64,
}

impl StudioDirectoryState {
    pub(crate) fn observe_agent_directory(
        &self,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::StudioAgentDirectoryState> {
        let signal = self.subscribe_agent_directory();
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |last| std::future::ready(Ok(owner.read_agent_directory_if_changed(last))),
            |value| value.state.revision(),
        )
    }

    pub(crate) fn observe_session_agents(
        &self,
        session_id: String,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::StudioSessionAgentsState>> {
        let session_id = pl_protocol::SessionId::new(session_id)
            .map_err(|_| crate::StudioError::invalid_argument("session_id is required"))?;
        let signal = self.subscribe_session_agents(&session_id);
        let owner = self.clone();
        Ok(LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |last| std::future::ready(Ok(owner.read_session_agents(&session_id, last))),
            |value| value.directory.state.revision(),
        ))
    }

    pub(crate) fn observe_child_interactions(
        &self,
        host_thread_id: String,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::StudioChildInteractionsState> {
        let signal = self.subscribe_child_interactions(host_thread_id.clone());
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                std::future::ready(Ok(Some(
                    owner.read_child_interactions_state(&host_thread_id),
                )))
            },
            |value| value.state.revision(),
        )
    }

    pub(crate) fn observe_project_directory(
        &self,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::StudioProjectDirectoryState> {
        let signal = self.subscribe_project_directory();
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                let owner = owner.clone();
                async move {
                    owner
                        .read_project_directory()
                        .await
                        .map(Some)
                        .map_err(crate::studio_error_from_anyhow)
                }
            },
            |value| value.state.revision(),
        )
    }

    pub(in crate::studio) fn persistence_writer(&self) -> &ThreadWriteBehindWriter {
        &self.writer
    }

    pub(in crate::studio) async fn drain_directory_writes(&self) -> anyhow::Result<()> {
        self.writer.flush().await?;
        Ok(())
    }
    pub(in crate::studio) fn new(store: StudioStore, writer: ThreadWriteBehindWriter) -> Self {
        // The catalog is already loaded. Register every persisted direct child before any
        // observation can publish a host collection; activation ancestry can omit siblings.
        let mut child_interactions = ChildInteractionsProjection::default();
        let catalog = store.catalog();
        let sessions = catalog.sessions();
        let agents = catalog.agents();
        let directory_rows = sessions
            .iter()
            .flat_map(|session| {
                catalog
                    .agents_for_session(&session.session_id)
                    .into_iter()
                    .map(move |agent| crate::studio::records::row_projection(session, &agent))
            })
            .collect::<Vec<_>>();
        child_interactions::prepare_entries(&mut child_interactions, &directory_rows);
        let project_entries = store.workspaces().entries();
        let query_projects = project_entries
            .iter()
            .map(|entry| entry.project())
            .collect::<Vec<_>>();
        let projects: Vec<_> = query_projects
            .iter()
            .zip(project_entries.iter())
            .filter(|(_, entry)| !entry.closed)
            .map(|(project, _)| project.clone())
            .collect::<Vec<_>>();
        let navigable = projects
            .iter()
            .filter(|record| project::is_public_project(store.paths(), record))
            .map(|record| record.id.as_str())
            .collect();
        let directory_updates = pl_bus::Bus::new();
        let thread_index = thread_directory::ThreadDirectoryIndex::new(
            sessions,
            agents,
            &query_projects,
            &navigable,
            directory_updates.clone(),
        );
        let events = Self {
            store,
            writer,
            revisions: Arc::new(ProductStateRevisions::default()),
            project_updates: Arc::new(tokio::sync::watch::Sender::new(())),
            directory_updates,
            thread_window_updates: Arc::new(tokio::sync::watch::Sender::new(())),
            project_snapshot: Arc::new(std::sync::Mutex::new(projects)),
            thread_index: Arc::new(std::sync::Mutex::new(thread_index)),
            directory_commands: Arc::new(Mutex::new(())),
            child_interactions: Arc::new(std::sync::Mutex::new(child_interactions)),
        };
        events.initialize_revision(&events.revisions.thread);
        events
    }

    fn initialize_revision(&self, state: &DomainRevision) {
        if state
            .revision
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            state.updated_at.store(unix_seconds(), Ordering::Release);
        }
    }

    fn bump(&self, state: &DomainRevision) {
        self.initialize_revision(state);
        state.revision.fetch_add(1, Ordering::AcqRel);
        state.updated_at.store(unix_seconds(), Ordering::Release);
    }

    fn resource<T>(&self, state: &DomainRevision, value: T) -> ObservedResource<T> {
        let revision = state.revision.load(Ordering::Acquire);
        let updated_at = state.updated_at.load(Ordering::Acquire);
        if revision == 0 {
            ObservedResource::uninitialized(updated_at)
        } else {
            ObservedResource::ready(revision, updated_at, value)
        }
    }

    fn revision(&self, state: &DomainRevision) -> (u64, i64) {
        (
            state.revision.load(Ordering::Acquire),
            state.updated_at.load(Ordering::Acquire),
        )
    }
}
