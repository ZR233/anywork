//! Studio 项目、会话、成员目录与子会话交互的已提交状态。
//!
//! Project 目录基线装载与应用在 `project`，Thread 当前摘要、有序 ID 索引
//! 与目录事实提交在 `thread_directory` 的 index / agent_directory / commands /
//! acp_titles 子模块。域内观察在提交状态和修订后收到通知。
//!
//! 公开的业务目录接口（宿主接线用；Runtime 侧的旧非公开 alias 由整合阶段清理）：
//! - 装配：`StudioDirectoryState::new(StudioStorage, ThreadWriteBehindWriter, pl_bus::Bus, validate_lease)`；
//! - 读取：`read_project_directory`、`read_thread_directory`、`read_threads_window`、
//!   `read_thread_metadata`、`query_threads`、
//!   `read_agent_directory(_if_changed)`、`read_session_agents`、`read_child_interactions_state`；
//! - 订阅：`subscribe_project_directory`、`subscribe_thread_metadata`、`subscribe_child_membership`、
//!   `subscribe_agent_directory`、`subscribe_session_agents`、`subscribe_child_interactions`、
//!   `subscribe_session_cost_directory`；
//! - 提交：`commit_directory`、`commit_session_update`、`commit_agent_update`、
//!   `commit_observed_thread_mode`、`commit_explicit_close`、`register_child_agent`、
//!   `fault_unregistered_child`、`update_child_interactions` 与 ACP 标题提交；
//! - 落库：`persistence_writer()`、`drain_directory_writes()`。
//!
//! `LatestObservation` 观察封装与宿主装配留在 Runtime；`validate_lease` 是宿主注入的物理
//! lease 身份规则，只在 durable close 事实的同一事务内应用。

mod child_interactions;
mod project;
#[cfg(test)]
mod snapshots_tests;
#[cfg(test)]
mod test_support;
mod thread_directory;

use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicI64, AtomicU64, Ordering},
};

use pl_studio_protocol::ObservedResource;
use tokio::sync::Mutex;

use crate::unix_seconds;
use pl_studio_storage::studio_store::StudioStorage;
use pl_studio_storage::write_behind::ThreadWriteBehindWriter;
pub use thread_directory::{
    AcpRemoteSessionClaim, AcpRemoteSessionConflict, NativeAgentObservation,
};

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
    store: StudioStorage,
    writer: ThreadWriteBehindWriter,
    revisions: Arc<ProductStateRevisions>,
    project_updates: Arc<tokio::sync::watch::Sender<()>>,
    directory_updates: pl_bus::Bus,
    project_snapshot: Arc<std::sync::Mutex<Vec<pl_studio_protocol::WorkspaceRecord>>>,
    /// 唯一当前目录摘要；锁顺序为 index → child projection / writer。
    /// 不跨 I/O 或 await；持久化批次不反写已提交的较新摘要。
    /// 其他快照 owner 同样持有自身同步锁直至 修订提交及通知 完成；
    /// Project 快照锁不与 index 同时持有。所有同步锁统一保留中毒后的 owner。
    thread_index: Arc<std::sync::Mutex<thread_directory::ThreadDirectoryIndex>>,
    /// Serialize durable commands only. Queries and hot writers never acquire this lock.
    directory_commands: Arc<Mutex<()>>,
    child_interactions: Arc<std::sync::Mutex<ChildInteractionsProjection>>,
    /// Physical identity rule for the durable close fact's embedded lease; owned by the runtime
    /// worktree owner and applied inside the same storage transaction.
    validate_lease: fn(&pl_studio_storage::worktree_lease::WorktreeLease) -> anyhow::Result<()>,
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
    children: BTreeMap<String, Vec<pl_studio_protocol::ChildInteractionSummary>>,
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
    pub fn persistence_writer(&self) -> &ThreadWriteBehindWriter {
        &self.writer
    }

    pub fn bus(&self) -> &pl_bus::Bus {
        &self.directory_updates
    }

    pub async fn drain_directory_writes(&self) -> anyhow::Result<()> {
        self.writer.flush().await?;
        Ok(())
    }
    pub fn new(
        store: StudioStorage,
        writer: ThreadWriteBehindWriter,
        bus: pl_bus::Bus,
        validate_lease: fn(&pl_studio_storage::worktree_lease::WorktreeLease) -> anyhow::Result<()>,
    ) -> Self {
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
                    .map(move |agent| crate::records::row_projection(session, &agent))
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
        let directory_updates = bus;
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
            project_snapshot: Arc::new(std::sync::Mutex::new(projects)),
            thread_index: Arc::new(std::sync::Mutex::new(thread_index)),
            directory_commands: Arc::new(Mutex::new(())),
            child_interactions: Arc::new(std::sync::Mutex::new(child_interactions)),
            validate_lease,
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
