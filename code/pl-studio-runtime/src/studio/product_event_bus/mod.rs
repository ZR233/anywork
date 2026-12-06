//! Studio 低频产品状态 owner 与事件通道：类型定义、事件发射与 revision 机械。
//!
//! Project 目录基线装载与应用在 `project`，Thread 当前摘要、有序 ID 索引
//! 与目录事实提交在 `thread_directory` 的 index / agent_directory / commands /
//! acp_titles 子模块；topic 通道注册与分发在 `topics`。

mod child_interactions;
mod project;
#[cfg(test)]
mod snapshots_tests;
mod thread_directory;
mod topics;

use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicI64, AtomicU64, Ordering},
};

use crate::ObservedResource;
use tokio::sync::{Mutex, broadcast};

use crate::{StudioProductEventEnvelope, StudioProductEventKind, StudioProductTopic};

use super::StudioStore;
use super::ids::unix_seconds;
use super::storage::write_behind::ThreadWriteBehindWriter;
pub(in crate::studio) use thread_directory::NativeAgentObservation;
pub(crate) use thread_directory::ThreadMetadataSignal;
#[cfg(test)]
pub(in crate::studio) use topics::ProductEventReceiver;
pub(crate) use topics::ProductTopicSignal;
use topics::{ProductPublication, TopicChannels};
pub use topics::{ProductTopicReceiver, ProductTopicRecvError, ProductTopicTryRecvError};
pub(in crate::studio) use topics::{TopicLease, TopicMap};

/// Studio 低频产品状态 owner 与事件通道。
///
/// 启动时以 `workspaces.toml` 建立 Project 小集合基线；运行期间 Project、Thread 与
/// Agent 目录快照都由内存增量提交维护。所有 `read_*` 都是纯查询，活动事件不得
/// 回读数据库覆盖当前事实。Thread 目录在启动时从已加载的 Catalog 建立唯一摘要集合，
/// `thread_index` 同步维护全部摘要、有序 ID 和查询所需的 Project 搜索投影；
/// SQLite `thread`/`project` 表只是 write-behind 镜像，运行期不作为第二读事实源。
///
/// GUI 订阅按 typed topic 登记（`subscribe_topic`）。工具目录使用领域所有者的
/// 作用域通知。混合通道仍保留用于验证产品事件交付。
#[derive(Clone)]
pub struct ProductEventBus {
    store: StudioStore,
    writer: ThreadWriteBehindWriter,
    /// runtime 内部消费者的显式混合通道；不面向 GUI transport。
    internal: broadcast::Sender<ProductPublication>,
    topics: Arc<std::sync::Mutex<TopicChannels>>,
    sequence: Arc<AtomicU64>,
    revisions: Arc<ProductStateRevisions>,
    project_snapshot: Arc<std::sync::Mutex<Vec<crate::WorkspaceRecord>>>,
    /// 唯一当前目录摘要；锁顺序为 index → child projection / writer / topics。
    /// 不跨 I/O 或 await；持久化批次不反写已提交的较新摘要。
    /// 其他快照 owner 同样持有自身同步锁直至 revision、载荷及 emit 完成；
    /// Project 快照锁不与 index 同时持有。所有同步锁统一保留中毒后的 owner。
    thread_index: Arc<std::sync::Mutex<thread_directory::ThreadDirectoryIndex>>,
    agent_history: Arc<thread_directory::AgentDirectoryHistory>,
    /// Serialize durable commands only. Queries and hot writers never acquire this lock.
    directory_commands: Arc<Mutex<()>>,
    /// 已发布的 Mode catalog revision；按真变才发，避免重复装载空转发布。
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

impl ProductEventBus {
    pub(in crate::studio) fn persistence_writer(&self) -> &ThreadWriteBehindWriter {
        &self.writer
    }

    pub(in crate::studio) async fn drain_directory_writes(&self) -> anyhow::Result<()> {
        self.writer.flush().await?;
        Ok(())
    }
    /// Invalidate current readers of one committed resource.
    pub(in crate::studio) fn notify_topic(&self, topic: &StudioProductTopic) {
        self.topics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .notify(topic);
    }

    /// Registers before the caller reads a baseline. Only source changes are retained, not frames.
    pub(crate) fn subscribe_topic_signal(&self, topic: &StudioProductTopic) -> ProductTopicSignal {
        TopicChannels::subscribe_signal(&self.topics, topic)
    }
    pub(in crate::studio) fn new(store: StudioStore, writer: ThreadWriteBehindWriter) -> Self {
        let (internal, _) = broadcast::channel(256);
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
        let thread_index = thread_directory::ThreadDirectoryIndex::new(
            sessions,
            agents,
            &query_projects,
            &navigable,
        );
        let events = Self {
            store,
            writer,
            internal,
            topics: Arc::new(std::sync::Mutex::new(TopicChannels::default())),
            sequence: Arc::new(AtomicU64::new(0)),
            revisions: Arc::new(ProductStateRevisions::default()),
            project_snapshot: Arc::new(std::sync::Mutex::new(projects)),
            thread_index: Arc::new(std::sync::Mutex::new(thread_index)),
            agent_history: Arc::default(),
            directory_commands: Arc::new(Mutex::new(())),
            child_interactions: Arc::new(std::sync::Mutex::new(child_interactions)),
        };
        events.initialize_revision(&events.revisions.thread);
        events
    }

    /// 订阅一个 typed 产品 topic；最后接收凭证离开时回收对应通知通道。
    ///
    /// 登记后只接收该领域的新事件，不重放无订阅者期间的事件。调用方应在登记后读取
    /// 当前领域基线；回收通道不删除快照、领域修订或全局序列。
    pub fn subscribe_topic(&self, topic: &StudioProductTopic) -> ProductTopicReceiver {
        TopicChannels::subscribe(&self.topics, topic)
    }

    /// runtime 内部消费者的显式订阅：接收全部产品事件。
    ///
    /// 该通道只服务 Studio runtime 自己的跨领域观察（工具目录刷新）；GUI transport
    /// 必须使用 typed topic 订阅，不得借用本通道后再在末端丢弃无关领域。
    #[cfg(test)]
    pub(in crate::studio) fn subscribe_internal(&self) -> ProductEventReceiver {
        // Serialize value demand with AgentDirectory's notification-only commit. A subscriber
        // admitted after that commit reads its baseline; one admitted before it gets a value.
        let _topics = self
            .topics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ProductEventReceiver::new(self.internal.subscribe())
    }

    pub fn current_sequence(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    /// 发布一条 canonical 事实：分配全局序列，按 topic 分发并同步内部通道。
    pub fn emit(&self, kind: StudioProductEventKind) -> StudioProductEventEnvelope {
        let envelope = self.event_envelope(kind);
        if self.internal.receiver_count() > 0 {
            let _ = self
                .internal
                .send(ProductPublication::Value(Arc::new(envelope.clone())));
        }
        self.topics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dispatch(&envelope);
        envelope
    }

    /// Preserve ordered value delivery for topics that expose transitions. Materialize only
    /// when a receiver was registered before the owner completed this change.
    pub(crate) fn emit_observed(
        &self,
        topic: &StudioProductTopic,
        build: impl FnOnce() -> StudioProductEventKind,
    ) {
        let mut topics = self
            .topics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let internal = self.internal.receiver_count() > 0;
        if !internal && !topics.has_value_receivers(topic) {
            topics.notify(topic);
            return;
        }
        let envelope = self.event_envelope(build());
        debug_assert_eq!(StudioProductTopic::of_kind(&envelope.kind), *topic);
        if internal {
            let _ = self
                .internal
                .send(ProductPublication::Value(Arc::new(envelope.clone())));
        }
        topics.dispatch(&envelope);
    }

    pub fn emit_model_performance_state(
        &self,
        state: pl_studio_statistics::StudioModelPerformanceSnapshot,
    ) -> StudioProductEventEnvelope {
        self.emit(StudioProductEventKind::ModelPerformanceStateChanged(state))
    }

    /// Allocate a delivery sequence for a frame assembled by its own consumer.
    pub(in crate::studio) fn event_envelope(
        &self,
        kind: StudioProductEventKind,
    ) -> StudioProductEventEnvelope {
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        StudioProductEventEnvelope {
            event_id: format!("studio-product-{sequence}"),
            sequence,
            created_at: unix_seconds(),
            kind,
        }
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
