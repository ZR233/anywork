//! 全局调用统计投影（`calls.sqlite`）与版本化 JSONL 滚动调用日志。
//!
//! 调用正文写入 `<calls>/logs/` 下的版本化 JSONL 段文件：单段最大 16 MiB、跨 UTC 自然日轮转、
//! 单条记录 1 MiB 上限（超过显式 `truncated`）、整体保留 7 天且总量不超过 256 MiB。启动、每 15
//! 分钟与每次轮转都会清理过期/超量段；清理失败记录为可重试降级并在下一次追加前阻塞增长，因此日志
//! 不会无限膨胀。段尾半条记录（进程在写入中途退出）在打开时回退到最后一个换行。
//!
//! `calls.sqlite` 保存按 `(kind,inference_id)` 唯一的调用事实、冻结费用、归属证据及提交修订。
//! 用量、费用和性能窗口按已提交事实查询；滚动日志索引由独立诊断任务维护。
//!
//! 统计写入器在提交后尽力交付诊断正文，诊断文件错误独立记录。队列满或写入失败
//! 在进程内按类型计数，不为新拒绝写入持久缺口票据；已有缺口表仅作为历史证据读取。
//!
//! 打开时会校验 `calls_meta.schema_version`：schema <= 4 的旧库先保全累计摘要、再把保留期正文转换
//! 进日志，全部成功后才前移版本并删除旧结构；schema 5 修复遗留样本外键。性能样本只由当前统计口径
//! （`calls_meta.throughput_epoch`）的记录建立，旧口径样本在口径切换时一次性丢弃，且不会从仍保留的
//! 旧日志回填。未来版本显式失败并保留原字节，不触碰用户 home 下的旧数据根。
//! schema 9 将全 effect 水位保全为仅供显式旧 checkpoint 迁移使用的 fence，生产写入只处理实际记录。
//! schema 13 把 `api_call_ledger` 重建为 Native/ACP 共用的广义终态账本，为账本、累计摘要、线程用量与
//! 性能样本增加 Agent 身份列，新增对端累计费用状态 `acp_cost_state`。旧记录的身份只能由目录 owner 的
//! 明确映射回填；无法判定来源的旧样本标记为 `legacyUnknown`，不升级为实测。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use crate::AcpCostSessionOrigin;
#[cfg(test)]
use crate::Source;
use crate::{InferenceBillingRecord, LegacyCostAmount};
use crate::{PerformanceSampleRow, PerformanceSummaryRow};
#[cfg(test)]
use any_agent::model::ModelUsage;
#[cfg(test)]
use any_agent::thread::{AttemptOutcome, ThreadEffectBatch, journal::AttemptUpdate};
use anyhow::{Context, Result, bail, ensure};
use pl_bus::{Signal, Subscription};
use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{
    ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, DatabaseTransaction,
    QueryResult, SqliteTransactionMode, Statement, TransactionOptions, TransactionTrait, Value,
};
use tokio::sync::{Notify, watch};
use tracing::Instrument;

mod acp;
mod agent_read;
mod event;
mod gaps;
pub mod identity;
mod log;
mod native;
mod native_facts;
#[cfg(feature = "benchmarks")]
#[cfg(feature = "benchmarks")]
pub mod observation;
mod performance;
pub(crate) use performance::ACP_TEXT_ESTIMATE;
mod schema;
mod summary;
mod usage;

// 这些合同由运行时统计服务在受理时构造；存储层测试同样直接构造它们。
pub(crate) use acp::{AcpCostFact, AcpGenerationFact, AcpGenerationSample, AcpTerminalFact};
pub(crate) use agent_read::{AgentHistoryRow, AgentMaterial};
use identity::ensure_thread_owner;
pub use identity::{CallAgentKey, CallIdentity, ThreadAgentMapping};
pub(crate) use performance::PERFORMANCE_SAMPLE_LIMIT;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use summary::{PurposeUsageProjection, SessionUsageProjection};

use event::CallLogRecord;
use log::{CallLog, LOG_CLEANUP_INTERVAL};

pub(crate) const CALLS_SCHEMA_VERSION: i64 = 16;
pub const CALLS_READ_CONNECTIONS: usize = 2;
/// `calls` 目录下日志段所在子目录名。
const CALL_LOG_DIR_NAME: &str = "logs";
/// 一天对应的秒数；日志轮转/保留期以 UTC 自然日为准。
pub(super) const SECONDS_PER_DAY: i64 = 86_400;
/// 单批最多应用的 mutation 数。
const MAX_BATCH_MUTATIONS: usize = 64;
/// 单批最多聚合的字节预算。
const MAX_BATCH_BYTES: usize = 4 * 1024 * 1024;
/// 队列条目数上限；达到后拒绝新的统计事实。
const MAX_QUEUE_MUTATIONS: usize = 4_096;
/// 队列保留字节软上限。
const MAX_QUEUE_BYTES: usize = 64 * 1024 * 1024;
/// 进入有界指数退避前允许的快速重试次数。
const FAST_RETRIES: usize = 3;
/// 瞬时失败的重试退避基值。
const RETRY_BACKOFF: Duration = Duration::from_millis(100);
/// 退化后的最大自动重试间隔。
const MAX_RETRY_BACKOFF: Duration = Duration::from_secs(30);

/// 调用结果类别；持久化为稳定字符串。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallStatus {
    #[cfg(test)]
    Running,
    Committed,
    #[cfg(test)]
    Rejected,
    Cancelled,
    Failed,
    #[cfg(test)]
    Interrupted,
}

impl CallStatus {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            #[cfg(test)]
            Self::Running => "running",
            Self::Committed => "committed",
            #[cfg(test)]
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            #[cfg(test)]
            Self::Interrupted => "interrupted",
        }
    }

    #[cfg(test)]
    pub(crate) const fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

/// 写入 retention：区分主循环调用与内部/辅助推理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallRetention {
    Turn,
    Internal,
}

impl CallRetention {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Turn => "turn",
            Self::Internal => "internal",
        }
    }
}

/// Absolute process-local material versions. A watch receiver may skip intermediate versions;
/// each version identifies a reason to reload the corresponding SQLite material, never a delta.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CallsMaterialVersions {
    pub(crate) performance: u64,
    pub(crate) costs: u64,
    pub(crate) status: u64,
}

/// Completion of actual writer work, including explicit rejection. Processed tickets are not
/// proofs that every preceding mutation succeeded; gap/error remain separate from progress.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CallsMaterialProgress {
    pub(crate) versions: CallsMaterialVersions,
    pub(crate) processed_ticket: u64,
    pub(crate) statistics_gap: bool,
    pub(crate) last_error: Option<String>,
}

/// Process-local writer watermarks for one Agent. Reading these never touches SQLite.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CallAgentProgress {
    pub(crate) admitted: u64,
    pub(crate) committed_revision: u64,
    pub(crate) gap: bool,
}

#[derive(Default)]
struct CallsWriterProgress {
    agents: BTreeMap<CallAgentKey, CallAgentProgress>,
    admitted: u64,
    processed: u64,
    gap: bool,
    losses: CallsLosses,
    gap_records: gaps::GapBuffer,
    last_error: Option<String>,
    status: u64,
    observation_sequence: u64,
    observation_exhausted: bool,
    health_generation: u64,
    active_costs: BTreeMap<String, ActiveCostProgress>,
}

struct ActiveCostProgress {
    users: usize,
    generation: u64,
}

impl CallsWriterProgress {
    fn allocate_observation_generation(&mut self) -> Option<u64> {
        if self.observation_exhausted {
            return None;
        }
        match self.observation_sequence.checked_add(1) {
            Some(next) => {
                self.observation_sequence = next;
                Some(next)
            }
            None => {
                self.observation_exhausted = true;
                None
            }
        }
    }

    /// Called with the same lock as the mutation that invalidates these cuts.
    /// Returns true only on transition into owner-wide exhaustion.
    fn invalidate_costs<'a>(&mut self, sessions: impl IntoIterator<Item = &'a str>) -> bool {
        for session in sessions {
            if !self.active_costs.contains_key(session) {
                continue;
            }
            let was_exhausted = self.observation_exhausted;
            let Some(generation) = self.allocate_observation_generation() else {
                return !was_exhausted;
            };
            self.active_costs
                .get_mut(session)
                .expect("active cost registration")
                .generation = generation;
        }
        false
    }

    fn pending(&self, session: &str, processed: u64) -> bool {
        self.agents
            .range(CallAgentKey::unbound(session)..)
            .take_while(|(key, _)| key.session_id == session)
            .any(|(_, progress)| progress.admitted > processed)
    }

    /// A worker panic can discard a reservation before a later batch advances
    /// beyond it. Only that exceptional path inspects other active sessions.
    fn active_pending_crossings(&self, processed: u64) -> Vec<String> {
        self.active_costs
            .keys()
            .filter(|session| {
                self.pending(session, self.processed) != self.pending(session, processed)
            })
            .cloned()
            .collect()
    }

    fn update_agent_commits<'a>(
        &mut self,
        agents: impl IntoIterator<Item = &'a CallAgentKey>,
        revision: u64,
    ) {
        for agent in agents {
            let entry = self.agents.entry(agent.clone()).or_default();
            entry.committed_revision = entry.committed_revision.max(revision);
        }
    }

    fn update_health(&mut self, gap: bool, error: Option<String>) -> bool {
        let gap = self.gap || gap;
        if self.gap == gap && self.last_error == error {
            return false;
        }
        self.gap = gap;
        self.last_error = error;
        // Compatibility status is separate from the checked observation allocator.
        self.status = self.status.saturating_add(1);
        let was_exhausted = self.observation_exhausted;
        if let Some(generation) = self.allocate_observation_generation() {
            self.health_generation = generation;
        }
        !was_exhausted && self.observation_exhausted
    }
}

/// The CallsStore part of a cut, not a directory or ledger revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCostProgressCut {
    pub generation: u64,
    pub health_generation: u64,
    pub pending: bool,
    pub gap: bool,
}

/// Performance materials captured in one short SQLite read transaction.
pub(crate) struct PerformanceStatisticsRead {
    pub(crate) history: Vec<PerformanceSampleRow>,
    pub(crate) summary: Vec<PerformanceSummaryRow>,
    pub(crate) native_summary: Vec<PerformanceSummaryRow>,
}

#[cfg(any(test, feature = "benchmarks", feature = "test-support"))]
pub use crate::ledger::SessionCostRollup;
use crate::ledger::SessionCostRollupRead;

mod batch;
mod cost_material;
mod dual_costs;
mod settlement;
use settlement::{CallsLosses, WriterTask};
pub use settlement::{CallsWriteError, CallsWriteReceipt, CallsWriteTarget};
mod queue;
mod worker;

use self::{batch::*, queue::*, worker::*};

/// 单一逻辑 writer 的共享状态：唯一 SQLite 连接、唯一滚动日志、唯一队列与水位。
struct CallsWriter {
    db: DatabaseConnection,
    #[cfg(feature = "benchmarks")]
    observation: Arc<observation::Observation>,
    log: tokio::sync::Mutex<CallLog>,
    queue: Mutex<MutationQueue>,
    progress: Mutex<CallsWriterProgress>,
    in_flight_mutations: AtomicU64,
    in_flight_last_ticket: AtomicU64,
    diagnostic_drops: AtomicU64,
    #[cfg(feature = "benchmarks")]
    diagnostic_progress: watch::Sender<DiagnosticProgress>,
    work_notify: Notify,
    retry_notify: Notify,
    processed_ticket: watch::Sender<u64>,
    materials: watch::Sender<CallsMaterialProgress>,
    writer_health: watch::Sender<()>,
    queue_revision: watch::Sender<(u64, i64)>,
    session_cost_signals: pl_bus::Bus,
    /// Encoded bytes of the batch currently being written; a read-only pressure observation.
    in_flight_bytes: AtomicU64,
    stopping: AtomicBool,
    finished: tokio_util::sync::CancellationToken,
    deleted_threads: Mutex<BTreeSet<String>>,
    /// 已永久删除的 `(session_id, agent_id)`；迟到的 ACP 统计不得复活它。
    deleted_agents: Mutex<BTreeSet<(String, String)>>,
}

#[cfg(feature = "benchmarks")]
#[derive(Clone, Copy, Default)]
struct DiagnosticProgress {
    through: u64,
    missing_at: Option<u64>,
    stopped: bool,
}

/// 全局调用库句柄；clone 共享同一条队列、日志与后台 writer。
#[derive(Clone)]
pub struct CallsStore {
    writer: Arc<CallsWriter>,
    reads: DatabaseConnection,
    /// 读取故障注入接缝：仅测试装配安装；生产路径不持有该状态。
    #[cfg(any(test, feature = "test-support"))]
    read_controls: Arc<Mutex<BTreeMap<ReadControlScope, CallReadControl>>>,
    task: Arc<tokio::sync::Mutex<WriterTask>>,
}

/// 读取故障注入接缝：由测试装配经 `set_*_read_control` 安装。
#[cfg(any(test, feature = "test-support"))]
pub enum CallReadControl {
    Fail,
    Pause {
        entered: tokio_util::sync::CancellationToken,
        resume: tokio_util::sync::CancellationToken,
    },
}

#[cfg(any(test, feature = "test-support"))]
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum ReadControlScope {
    Thread(String),
    History(CallAgentKey),
}

pl_bus::channel_family!(SESSION_COSTS: String => (), Signal);

pub struct SessionCostSignal {
    receiver: Subscription<(), Signal>,
    progress: SessionCostProgressView,
}

/// A read-only reference to one counted registration, with no receiver or
/// strong reference to the writer. Cloning it does not register another user.
#[derive(Clone)]
pub struct SessionCostProgressView(Arc<SessionCostProgressRegistration>);

struct SessionCostProgressRegistration {
    writer: std::sync::Weak<CallsWriter>,
    session: pl_protocol::SessionId,
    active: bool,
}

impl SessionCostProgressView {
    /// Borrow this registration for the whole read, including its SQL await.
    /// Exhaustion affects validation only; legacy notification delivery remains open.
    pub fn progress_cut(&self) -> Result<SessionCostProgressCut> {
        let registration = &self.0;
        let writer = registration
            .writer
            .upgrade()
            .context("calls writer is gone")?;
        let progress = writer.progress();
        ensure!(
            !progress.observation_exhausted,
            "session costs progress generation exhausted"
        );
        ensure!(
            registration.active,
            "session costs progress registration limit reached"
        );
        let entry = progress
            .active_costs
            .get(registration.session.as_str())
            .context("session costs registration is gone")?;
        Ok(SessionCostProgressCut {
            generation: entry.generation,
            health_generation: progress.health_generation,
            pending: progress.pending(registration.session.as_str(), progress.processed),
            gap: progress.gap,
        })
    }
}

impl SessionCostSignal {
    pub fn progress_view(&self) -> SessionCostProgressView {
        self.progress.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn progress_cut(&self) -> Result<SessionCostProgressCut> {
        self.progress.progress_cut()
    }

    // The receiver cannot outlive its wake registration; an admitted read
    // can independently retain the progress lease through its SQL await.
    pub async fn changed(&mut self) -> Result<(), pl_bus::RecvError> {
        self.receiver.changed().await
    }

    pub fn mark_current(&mut self) {
        self.receiver.mark_current();
    }
}

impl Drop for SessionCostProgressRegistration {
    fn drop(&mut self) {
        if self.active
            && let Some(writer) = self.writer.upgrade()
        {
            let mut progress = writer.progress();
            if let Some(entry) = progress.active_costs.get_mut(self.session.as_str())
                && let Some(users) = entry.users.checked_sub(1)
            {
                entry.users = users;
                if users == 0 {
                    progress.active_costs.remove(self.session.as_str());
                }
            }
        }
    }
}

/// Read cut of the single call writer's diagnostic queue.
pub struct CallsQueueProgress {
    pub revision: u64,
    pub updated_at: i64,
    pub pending_operations: u64,
    pub pending_bytes: u64,
    pub in_flight_bytes: u64,
    pub oldest_pending_at: Option<i64>,
    pub last_error: Option<String>,
    pub statistics_gap: bool,
}

impl CallsWriter {
    #[cfg(feature = "benchmarks")]
    fn diagnostic_unavailable(&self, first_ticket: u64) {
        self.diagnostic_progress.send_modify(|progress| {
            progress.missing_at = Some(
                progress
                    .missing_at
                    .map_or(first_ticket, |prior| prior.min(first_ticket)),
            );
        });
    }

    fn queue_changed(&self) {
        self.queue_revision.send_modify(|(revision, updated_at)| {
            *revision = revision.saturating_add(1);
            *updated_at = crate::unix_seconds().saturating_mul(1000);
        });
    }

    fn wake_cost_sessions<'a>(&self, ids: impl IntoIterator<Item = &'a str>) {
        for id in ids {
            let _ = self
                .session_cost_signals
                .notify(SESSION_COSTS.at(id.to_owned()));
        }
    }

    fn progress(&self) -> std::sync::MutexGuard<'_, CallsWriterProgress> {
        self.progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wake_observation_exhaustion(&self, exhausted: bool) {
        if exhausted {
            self.writer_health.send_replace(());
        }
    }

    fn admit_mutation(&self, mutation: CallMutation) -> Result<u64> {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if mutation
            .agent()
            .is_some_and(|agent| deleted_agent(self, agent))
        {
            return Err(crate::StatisticsAdmissionError::Closed.into());
        }
        let bytes = mutation.estimated_bytes();
        let stopping = self.stopping.load(Ordering::Acquire);
        let over_count = queue.len() as u64 + self.in_flight_mutations.load(Ordering::Acquire)
            >= MAX_QUEUE_MUTATIONS as u64;
        let over_bytes = queue.bytes.saturating_add(bytes) as u64
            + self.in_flight_bytes.load(Ordering::Acquire)
            > MAX_QUEUE_BYTES as u64;
        if stopping || over_count || over_bytes {
            let reason = if stopping {
                crate::AdmissionGapReason::WriterClosed
            } else if over_bytes && !over_count {
                crate::AdmissionGapReason::QueueBytes
            } else {
                crate::AdmissionGapReason::QueueFull
            };
            let exhausted = {
                let mut progress = self.progress();
                if let Some(agent) = mutation.agent() {
                    progress.agents.entry(agent.clone()).or_default().gap = true;
                }
                progress.gap_records.record(mutation.agent(), reason);
                progress.losses.record(mutation.export_run_id(), None);
                let error = progress.last_error.clone();
                progress.update_health(true, error)
            };
            drop(queue);
            publish_status(self);
            self.wake_observation_exhaustion(exhausted);
            self.materials.send_modify(|_| {});
            self.work_notify.notify_one();
            bail!(match reason {
                crate::AdmissionGapReason::WriterClosed => "call writer is stopping",
                crate::AdmissionGapReason::QueueBytes => "call writer queue byte budget exceeded",
                _ => "call writer queue is full",
            });
        }
        let wake_session = mutation.cost_session().map(str::to_owned);
        let attributed = mutation.agent().is_some();
        let key = mutation
            .agent()
            .cloned()
            .or_else(|| wake_session.as_deref().map(CallAgentKey::unbound));
        let (ticket, exhausted) = {
            let mut progress = self.progress();
            let ticket = progress
                .admitted
                .checked_add(1)
                .context("calls admission ticket exhausted")?;
            queue.push_back(QueuedCallMutation {
                ticket,
                accepted_at: tokio::time::Instant::now(),
                accepted_at_millis: crate::unix_seconds().saturating_mul(1000),
                bytes,
                mutation,
            });
            progress.admitted = ticket;
            if let Some(key) = key {
                progress.agents.entry(key).or_default().admitted = ticket;
            }
            (ticket, progress.invalidate_costs(wake_session.as_deref()))
        };
        #[cfg(feature = "benchmarks")]
        self.observation.queue(queue.len(), queue.bytes);
        self.queue_changed();
        drop(queue);
        self.wake_cost_sessions(wake_session.as_deref());
        self.wake_observation_exhaustion(exhausted);
        if attributed || ticket.saturating_sub(1) <= *self.processed_ticket.borrow() {
            self.materials.send_modify(|_| {});
        }
        self.work_notify.notify_one();
        Ok(ticket)
    }
}

impl CallsStore {
    pub fn queue_progress(&self) -> CallsQueueProgress {
        let queue = self
            .writer
            .queue
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (revision, updated_at) = *self.writer.queue_revision.borrow();
        let progress = self.writer.materials.borrow();
        let in_flight = self.writer.in_flight_bytes.load(Ordering::Acquire);
        CallsQueueProgress {
            revision,
            updated_at,
            pending_operations: queue.len() as u64,
            pending_bytes: queue.bytes as u64,
            in_flight_bytes: in_flight,
            oldest_pending_at: queue.front().map(|entry| entry.accepted_at_millis),
            last_error: progress.last_error.clone(),
            statistics_gap: progress.statistics_gap,
        }
    }

    pub fn subscribe_queue(&self) -> watch::Receiver<(u64, i64)> {
        self.writer.queue_revision.subscribe()
    }

    pub fn statistics_gap(&self) -> bool {
        self.writer.progress().gap
    }

    #[cfg(test)]
    pub(crate) fn mark_statistics_gap(&self) {
        self.writer.record_admission_loss(None);
    }

    /// Opens the calls store with a caller-owned shared [`pl_bus::Bus`] and starts its writer.
    pub async fn open_with_bus(path: &Path, bus: pl_bus::Bus) -> Result<Self> {
        let store = Self::prepare_with_bus(path, bus).await?;
        store.start().await;
        Ok(store)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn open(path: &Path) -> Result<Self> {
        Self::open_with_bus(path, pl_bus::Bus::new()).await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn prepare(path: &Path) -> Result<Self> {
        Self::prepare_with_bus(path, pl_bus::Bus::new()).await
    }

    /// Prepares the calls store schema and read pools with a caller-owned shared [`pl_bus::Bus`].
    ///
    /// The store never closes the injected bus; the owning runtime closes it during shutdown.
    pub async fn prepare_with_bus(path: &Path, bus: pl_bus::Bus) -> Result<Self> {
        schema::inspect_existing(path).await?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let root_dir = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let mut options = pl_studio_db_support::sqlite_file::sqlite_file_options(
            path,
            pl_studio_db_support::sqlite_file::SqliteFileMode::Create,
            |options| {
                options
                    .journal_mode(SqliteJournalMode::Wal)
                    .synchronous(SqliteSynchronous::Normal)
                    .busy_timeout(Duration::from_secs(5))
                    .foreign_keys(true)
            },
        )
        .await?;
        options
            .max_connections(2)
            .min_connections(2)
            .connect_timeout(Duration::from_secs(8))
            .acquire_timeout(Duration::from_secs(8))
            .sqlx_logging(false);
        let db = Database::connect(options).await?;
        if let Err(error) = schema::initialize(&db, &root_dir).await {
            let error = pl_studio_db_support::migration_policy::input_error(error);
            if let Err(cleanup) = db.close().await {
                return Err(error.context(format!("calls database cleanup failed: {cleanup}")));
            }
            return Err(error);
        }
        let mut log = CallLog::open(root_dir.join(CALL_LOG_DIR_NAME)).await?;
        if let Err(error) = log.rebuild_index(&db).await {
            tracing::warn!(%error, "调用日志索引重建失败，诊断降级");
        }
        if let Err(error) = maintenance(&db, &mut log).await {
            tracing::warn!(%error, "调用日志启动清理失败，稍后重试");
        }
        // Agent projections must not consume connections needed to commit the ledger.
        let mut read_options = pl_studio_db_support::sqlite_file::sqlite_file_options(
            path,
            pl_studio_db_support::sqlite_file::SqliteFileMode::ReadOnly,
            |options| options.busy_timeout(Duration::from_secs(5)),
        )
        .await?;
        read_options
            .max_connections(CALLS_READ_CONNECTIONS as u32)
            .connect_timeout(Duration::from_secs(8))
            .acquire_timeout(Duration::from_secs(8))
            .sqlx_logging(false);
        let reads = Database::connect(read_options).await?;
        let (processed_ticket, _) = watch::channel(0u64);
        let writer = Arc::new(CallsWriter {
            db,
            #[cfg(feature = "benchmarks")]
            observation: log.observation.clone(),
            log: tokio::sync::Mutex::new(log),
            queue: Mutex::new(MutationQueue::default()),
            progress: Mutex::new(CallsWriterProgress::default()),
            in_flight_mutations: AtomicU64::new(0),
            in_flight_last_ticket: AtomicU64::new(0),
            diagnostic_drops: AtomicU64::new(0),
            #[cfg(feature = "benchmarks")]
            diagnostic_progress: watch::channel(DiagnosticProgress::default()).0,
            work_notify: Notify::new(),
            retry_notify: Notify::new(),
            processed_ticket,
            materials: watch::channel(CallsMaterialProgress::default()).0,
            writer_health: watch::channel(()).0,
            queue_revision: watch::channel((0, 0)).0,
            session_cost_signals: bus,
            in_flight_bytes: AtomicU64::new(0),
            stopping: AtomicBool::new(false),
            finished: tokio_util::sync::CancellationToken::new(),
            deleted_threads: Mutex::new(BTreeSet::new()),
            deleted_agents: Mutex::new(BTreeSet::new()),
        });
        Ok(Self {
            writer,
            reads,
            #[cfg(any(test, feature = "test-support"))]
            read_controls: Default::default(),
            task: Arc::new(tokio::sync::Mutex::default()),
        })
    }

    #[cfg(feature = "benchmarks")]
    pub fn observation(&self) -> &Arc<observation::Observation> {
        &self.writer.observation
    }

    /// 测试夹具：只按 thread 删除、不带 Agent 墓碑的入口；生产的永久删除先解析 Agent 并
    /// 撤销租约，再经 [`Self::delete_threads_and_agents`]。
    #[cfg(test)]
    pub(crate) async fn delete_threads(&self, thread_ids: &[String]) -> Result<()> {
        self.delete_threads_and_agents(thread_ids, &[]).await
    }

    /// 在同一事务内永久删除受控 thread 集合与指定 Agent 的全部统计，并封锁其迟到写入。
    ///
    /// 调用方先从 AgentKey 解析出受控 thread 集合、撤销 producer 租约，再调用本入口；同一
    /// Session 的其他 Agent 不受影响。会话归档与成员普通关闭不走这里。
    pub async fn delete_threads_and_agents(
        &self,
        thread_ids: &[String],
        agents: &[CallAgentKey],
    ) -> Result<()> {
        {
            let _log = self.writer.log.lock().await;
            {
                let mut deleted = self
                    .writer
                    .deleted_threads
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                deleted.extend(thread_ids.iter().cloned());
            }
            self.writer
                .deleted_agents
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend(
                    agents
                        .iter()
                        .map(|agent| (agent.session_id.clone(), agent.agent_id.clone())),
                );
        }
        let target = self.admitted_ticket();
        let mut processed = self.writer.processed_ticket.subscribe();
        let mut health = self.subscribe_writer_health();
        self.writer.work_notify.notify_one();
        while *processed.borrow_and_update() < target {
            ensure!(
                !self.writer.stopping.load(Ordering::Acquire),
                "calls writer stopped before deletion drain"
            );
            if let Some(error) = self.last_error() {
                anyhow::bail!("calls deletion drain failed: {error}");
            }
            tokio::select! {
                result = processed.changed() => result.context("calls writer stopped before deletion drain")?,
                result = health.changed() => result.context("calls writer stopped before deletion drain")?,
                () = self.writer.finished.cancelled() => {
                    ensure!(*processed.borrow() >= target, "calls writer stopped before deletion drain");
                }
            }
        }
        let ids = thread_ids.iter().cloned().collect::<BTreeSet<_>>();
        let agents = agents.to_vec();
        // Once mutation starts it must retain the lock across atomic replacement, even if
        // the caller is cancelled. close() also waits for this same log lock.
        let writer = self.writer.clone();
        let thread_ids = thread_ids.to_vec();
        let span = tracing::info_span!(
            "calls_delete_threads",
            operation = "permanent_delete_calls",
            thread_count = thread_ids.len(),
            agent_count = agents.len(),
        );
        tokio::spawn(
            async move {
                let mut log = writer.log.lock().await;
                log.delete_threads(&writer.db, &ids).await?;
                let tx = writer.db.begin().await?;
                let mut affected_agents = BTreeSet::new();
                let mut affected_roots = BTreeSet::new();
                let mut cost_batch = cost_material::CostBatch::default();
                for id in &ids {
                    for (owner, prompt) in agent_read::read_thread_prompts(&tx, id).await? {
                        cost_batch.remove_prompt(&tx, &owner, &prompt).await?;
                    }
                    for row in tx.query_all_raw(statement(
                        "SELECT root_thread_id,session_id,agent_id FROM api_call_ledger WHERE thread_id=?1
                         UNION SELECT thread_id,session_id,agent_id FROM legacy_usage_carry WHERE thread_id=?1
                         UNION SELECT thread_id,session_id,agent_id FROM legacy_performance_evidence WHERE thread_id=?1",
                        vec![id.clone().into()],
                    )).await? {
                        match (row.try_get::<Option<String>>("", "session_id")?,
                               row.try_get::<Option<String>>("", "agent_id")?) {
                            (Some(session), Some(agent)) => {
                                affected_agents.insert(CallAgentKey::new(session, agent)?);
                            }
                            (None, None) => {
                                affected_roots.insert(row.try_get::<String>("", "root_thread_id")?);
                            }
                            _ => bail!("partially attributed call ledger row"),
                        }
                    }
                    for table in [
                        "call_log_index",
                        "api_call_ledger",
                        "legacy_call_usage_summary",
                        "legacy_usage_carry",
                        "legacy_performance_evidence",
                        "legacy_call_fences",
                        "legacy_auxiliary_usage",
                    ] {
                        tx.execute_raw(statement(
                            &format!("DELETE FROM {table} WHERE thread_id=?"),
                            vec![id.clone().into()],
                        ))
                        .await?;
                    }
                }
                for agent in &affected_agents {
                    if !agents.contains(agent) {
                        cost_batch.touch_agent(agent);
                    }
                }
                for agent in &agents {
                    cost_batch.remove_reports(&tx, agent).await?;
                    tx.execute_raw(statement(
                        "DELETE FROM call_agent_revisions WHERE session_id=? AND agent_id=?",
                        agent_read::agent_values(agent),
                    )).await?;
                    gaps::delete_agent_gaps(&tx, agent).await?;
                }
                let mut changed_sessions = acp::delete_cost_state(&tx, &agents).await?;
                changed_sessions
                    .extend(affected_agents.iter().map(|agent| agent.session_id.clone()));
                changed_sessions.extend(affected_roots.iter().cloned());
                for session in &changed_sessions {
                    cost_batch.touch_session(session);
                }
                let revision = if changed_sessions.is_empty() {
                    summary::projection_revision(&tx).await?
                } else {
                    summary::advance_projection_revision(&tx).await?
                };
                cost_batch.write(&tx, revision).await?;
                tx.commit().await?;
                let touched_sessions: BTreeSet<_> = changed_sessions
                    .iter()
                    .map(String::as_str)
                    .chain(agents.iter().map(|agent| agent.session_id.as_str()))
                    .collect();
                let exhausted = {
                    let mut progress = writer.progress();
                    progress.update_agent_commits(
                        affected_agents
                            .iter()
                            .filter(|agent| !agent.agent_id.is_empty() && !agents.contains(agent)),
                        u64::try_from(revision)?,
                    );
                    for agent in &agents {
                        progress.agents.remove(agent);
                        progress.gap_records.remove_agent(agent);
                    }
                    progress.invalidate_costs(touched_sessions.iter().copied())
                };
                writer.wake_observation_exhaustion(exhausted);
                writer.wake_cost_sessions(touched_sessions);
                if !changed_sessions.is_empty() {
                    writer
                        .materials
                        .send_modify(|progress| {
                            progress.versions.costs += 1;
                            progress.versions.performance += 1;
                        });
                }
                Ok::<_, anyhow::Error>(())
            }
            .instrument(span),
        )
        .await
        .context("failed to join calls deletion")??;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn seed_fixture_usage(&self, fixture: SessionUsageProjection) -> Result<()> {
        use any_agent::model::ApiCallEvent;
        use any_agent::thread::ApiCallEventSink;
        use pl_model::completion::{InferenceAttemptMetadata, InferenceAttemptOutcome};
        use pl_model::model::{
            CostAssessment, CostEvidence, CostValue, Currency, Money, UsageCosts, UsageReport,
            ZeroCostReason, parse_decimal,
        };
        use pl_model::runtime::{ModelSubAttemptReceipt, SETTLEMENT_VERSION, model_sub_attempt_id};

        let sink = self.native_call_sink_for_agent(
            &fixture.root_thread_id,
            &fixture.thread_id,
            None,
            None,
        );
        let mut purposes = fixture.purpose_costs;
        if purposes.is_empty() {
            purposes.push(PurposeUsageProjection {
                purpose: None,
                estimated_costs: Vec::new(),
            });
        }
        for (purpose_index, purpose) in purposes.into_iter().enumerate() {
            let costs = if purpose.estimated_costs.is_empty() {
                vec![None]
            } else {
                purpose.estimated_costs.into_iter().map(Some).collect()
            };
            for (cost_index, cost) in costs.into_iter().enumerate() {
                let attempt = format!(
                    "fixture:{}:{}:{}:{purpose_index}:{cost_index}",
                    fixture.root_thread_id, fixture.thread_id, fixture.revision
                );
                let mut costs = UsageCosts::default();
                if let Some(cost) = cost {
                    let currency = Currency::new(cost.currency)?;
                    let amount = parse_decimal(&cost.amount.to_string())?;
                    costs.standard = CostAssessment {
                        value: if amount.is_zero() {
                            CostValue::Zero {
                                currency: Some(currency),
                                reason: ZeroCostReason::ZeroRate,
                                evidence: CostEvidence::OfficialTariff,
                            }
                        } else {
                            CostValue::Known {
                                amount: Money { currency, amount },
                                evidence: CostEvidence::OfficialTariff,
                            }
                        },
                        tariff_snapshot: None,
                        breakdown: None,
                    };
                }
                let receipt = ModelSubAttemptReceipt {
                    turn_id: None,
                    attempt_id: attempt.clone(),
                    logical_request_id: attempt.clone(),
                    generation: 0,
                    retry: 0,
                    provider_failure: None,
                    message: None,
                    billing: InferenceBillingRecord {
                        billing_context: None,
                        legacy_accounting: None,
                        inference_id: model_sub_attempt_id(&attempt, 0),
                        attempt: Some(InferenceAttemptMetadata {
                            logical_request_id: attempt.clone(),
                            core_attempt_id: attempt.clone(),
                            generation: 0,
                            stage: pl_protocol::ProviderFailureStage::Stream,
                            outcome: InferenceAttemptOutcome::Succeeded,
                            usage_is_terminal: true,
                        }),
                        purpose: purpose.purpose.clone(),
                        account_id: "fixture".into(),
                        account_display_name: None,
                        model_id: Some("fixture".into()),
                        model_observation: None,
                        effort: None,
                        requested_service_tier: None,
                        context_window: None,
                        accounting: crate::InferenceAccounting {
                            costs,
                            request_started_at: None,
                            usage: if fixture.has_incomplete_usage {
                                UsageReport::default()
                            } else {
                                UsageReport {
                                    input_tokens: Some(1),
                                    output_tokens: Some(1),
                                    cache_read_tokens: Some(0),
                                    cache_write_tokens: Some(0),
                                    reasoning_tokens: Some(0),
                                    total_tokens: Some(2),
                                }
                            },
                        },
                        prompt_generation: None,
                        prompt_cache_policy: None,
                        prefix_changed_reason: None,
                        orchestration: Default::default(),
                        timing: None,
                        recorded_at: crate::unix_seconds(),
                    },
                };
                let admitted_before = self.admitted_ticket();
                sink.try_admit_receipt(ApiCallEvent {
                    turn_id: None,
                    attempt_id: attempt,
                    generation: 0,
                    payload: any_agent::context::OpaquePayload::new(
                        "pl.model.sub-attempt-settlement",
                        SETTLEMENT_VERSION,
                        serde_json::to_string(&receipt)?,
                    )?,
                })
                .map_err(|error| anyhow::anyhow!("synthetic call was not admitted: {error:?}"))?;
                ensure!(
                    self.admitted_ticket() > admitted_before,
                    "synthetic call was not admitted"
                );
            }
        }
        Ok(())
    }

    /// 当前已受理的最高统计 ticket，供持久化进度观测。
    pub fn admitted_ticket(&self) -> u64 {
        self.writer.progress().admitted
    }

    /// 最近一次调用写入错误（瞬时重试与显式拒绝都会记录，直到一次成功写入清除）。
    pub fn last_error(&self) -> Option<String> {
        self.writer.progress().last_error.clone()
    }

    /// 当前已处理的最高 ticket；提交或显式拒绝均会推进，不证明成功物化。
    pub fn processed_ticket(&self) -> u64 {
        *self.writer.processed_ticket.borrow()
    }

    #[cfg(any(test, feature = "benchmarks", feature = "test-support"))]
    pub fn subscribe_processed_ticket(&self) -> watch::Receiver<u64> {
        self.writer.processed_ticket.subscribe()
    }

    /// Benchmark-only optional barrier: wait for diagnostics through an already processed ticket.
    /// This does not change accounting admission or commit and rejects any diagnostic loss.
    #[cfg(feature = "benchmarks")]
    pub async fn wait_diagnostics_through(&self, ticket: u64) -> Result<()> {
        let mut progress = self.writer.diagnostic_progress.subscribe();
        loop {
            let state = *progress.borrow_and_update();
            ensure!(
                !state.missing_at.is_some_and(|missing| missing <= ticket),
                "call diagnostics unavailable through ticket {ticket}"
            );
            if state.through >= ticket {
                return Ok(());
            }
            ensure!(
                !state.stopped,
                "call diagnostics worker stopped before ticket {ticket}"
            );
            progress
                .changed()
                .await
                .context("diagnostic writer stopped before barrier")?;
        }
    }

    #[cfg(feature = "test-support")]
    pub fn material_versions_for_test(&self) -> (u64, u64, u64) {
        let versions = self.writer.materials.borrow().versions;
        (versions.performance, versions.costs, versions.status)
    }

    #[cfg(feature = "test-support")]
    pub async fn join_stopped_writer_for_test(&self) -> Result<()> {
        self.join_stopped_writer().await
    }

    pub(crate) fn subscribe_materials(&self) -> watch::Receiver<CallsMaterialProgress> {
        self.writer.materials.subscribe()
    }

    pub fn subscribe_writer_health(&self) -> watch::Receiver<()> {
        self.writer.writer_health.subscribe()
    }

    pub fn subscribe_session_costs(
        &self,
        session_id: &pl_protocol::SessionId,
    ) -> SessionCostSignal {
        // Register the wake before reading progress. Commit and read validation
        // still use the original progress lock and its generations.
        let receiver = self
            .writer
            .session_cost_signals
            .subscribe(SESSION_COSTS.at(session_id.to_string()))
            .expect("calls writer owns the signal bus");
        let (active, exhausted) = {
            let mut progress = self.writer.progress();
            let was_exhausted = progress.observation_exhausted;
            let active = if was_exhausted {
                false
            } else if let Some(entry) = progress.active_costs.get_mut(session_id.as_str()) {
                if let Some(users) = entry.users.checked_add(1) {
                    entry.users = users;
                    true
                } else {
                    false
                }
            } else if let Some(generation) = progress.allocate_observation_generation() {
                progress.active_costs.insert(
                    session_id.to_string(),
                    ActiveCostProgress {
                        users: 1,
                        generation,
                    },
                );
                true
            } else {
                false
            };
            (active, !was_exhausted && progress.observation_exhausted)
        };
        self.writer.wake_observation_exhaustion(exhausted);
        SessionCostSignal {
            receiver,
            progress: SessionCostProgressView(Arc::new(SessionCostProgressRegistration {
                writer: Arc::downgrade(&self.writer),
                session: session_id.clone(),
                active,
            })),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn has_session_cost_subscribers(&self, session_id: &pl_protocol::SessionId) -> bool {
        self.writer
            .session_cost_signals
            .has_subscribers(&SESSION_COSTS.at(session_id.to_string()))
    }

    #[cfg(test)]
    pub(crate) fn session_costs_pending(
        &self,
        session_id: &pl_protocol::SessionId,
        processed: u64,
    ) -> bool {
        self.writer
            .progress()
            .pending(session_id.as_str(), processed)
    }

    /// Best-effort call statistics. Full task identities and deliveries belong to history.sqlite.
    /// An unavailable/full statistics queue never blocks the executing Thread.
    ///
    /// 这里只从 effect 提取轻量调用记录，绝不 clone/encode 整个 [`ThreadEffectBatch`]，
    /// 也不把 context / tools 带进队列。
    #[cfg(test)]
    fn record_effect(&self, effect: &ThreadEffectBatch) {
        let sequence = i64::try_from(effect.sequence).unwrap_or(i64::MAX);
        let mut records: Vec<_> = effect
            .attempt
            .as_ref()
            .map(|attempt| {
                event::attempt_record(&effect.thread_id, sequence, effect.committed_at, attempt)
            })
            .into_iter()
            .collect();
        records.extend(effect.deliveries.iter().map(|delivery| {
            event::tool_record(
                &effect.thread_id,
                effect
                    .tasks
                    .iter()
                    .find(|task| task.call_id == delivery.call_id)
                    .map(|task| task.turn_id.clone()),
                sequence,
                effect.committed_at,
                delivery,
            )
        }));
        if records.is_empty() {
            return;
        }
        if self.writer.stopping.load(Ordering::Acquire) {
            record_statistics_gap(
                &self.writer,
                "call statistics writer is stopping".to_owned(),
            );
            return;
        }
        let records = match records
            .into_iter()
            .map(PreparedRecord::new)
            .collect::<Result<Vec<_>>>()
        {
            Ok(records) => records,
            Err(error) => {
                record_statistics_gap(&self.writer, error.to_string());
                return;
            }
        };
        #[cfg(feature = "benchmarks")]
        for _ in &records {
            self.writer
                .observation
                .increment(observation::Metric::LogRecordEncode);
        }
        self.enqueue_best_effort(CallMutation::Records(records));
    }

    /// 同步受理一条原生物理子尝试回执并交回 ticket；与 ACP 事实共用同一有界队列。
    pub(crate) fn admit_native_receipt(
        &self,
        root_thread_id: &str,
        thread_id: &str,
        run_id: Option<Arc<str>>,
        identity: Option<CallIdentity>,
        mut receipt: any_agent::model::ApiCallEvent,
    ) -> Result<u64> {
        if identity
            .as_ref()
            .is_some_and(|identity| deleted_agent(&self.writer, &identity.agent))
        {
            return Err(crate::StatisticsAdmissionError::Closed.into());
        }
        if let Err(error) = native::NativeCall::compact_diagnostic(&mut receipt) {
            self.writer.record_admission_loss_detailed(
                identity.as_ref().map(|identity| &identity.agent),
                run_id.as_deref(),
                crate::AdmissionGapReason::Invalid,
                Some(&receipt.attempt_id),
            );
            return Err(error.context(crate::StatisticsAdmissionError::Invalid {
                reason: "oversized native receipt could not be decoded",
            }));
        }
        self.admit_mutation(CallMutation::Native(Box::new(native::NativeCall {
            root_thread_id: Arc::from(root_thread_id),
            thread_id: Arc::from(thread_id),
            run_id,
            identity,
            receipt,
        })))
    }

    /// Synchronously records a typed, process-local loss without awaiting SQL.
    pub(crate) fn record_admission_gap(
        &self,
        agent: Option<&CallAgentKey>,
        run_id: Option<&str>,
        reason: crate::AdmissionGapReason,
        record_id: Option<&str>,
    ) {
        self.writer
            .record_admission_loss_detailed(agent, run_id, reason, record_id);
    }

    /// 受理一个 ACP prompt 终态；受理只入队，durability 由 writer 提交后推进。
    pub(crate) fn admit_acp_terminal(&self, fact: AcpTerminalFact) -> Result<u64> {
        fact.validate()?;
        self.admit_mutation(CallMutation::AcpTerminal(Box::new(fact)))
    }

    /// 受理一条已归属的 AGY 生成明细；它可以先于所属 prompt 终态入队。
    pub(crate) fn admit_acp_generation(&self, fact: AcpGenerationFact) -> Result<u64> {
        fact.validate()?;
        self.admit_mutation(CallMutation::AcpGeneration(Box::new(fact)))
    }

    /// 受理对端累计费用快照；金额非法时在受理前拒绝，不进入队列。
    pub(crate) fn admit_acp_cost(&self, fact: AcpCostFact) -> Result<u64> {
        fact.validate()?;
        self.admit_mutation(CallMutation::AcpCost(Box::new(fact)))
    }

    /// 同步受理一条统计事实并交回 ticket；队列满或写入器停机时标记统计缺口并返回错误。
    fn admit_mutation(&self, mutation: CallMutation) -> Result<u64> {
        self.writer.admit_mutation(mutation)
    }

    pub(crate) fn agent_progress(&self, agent: &CallAgentKey) -> CallAgentProgress {
        self.writer
            .progress()
            .agents
            .get(agent)
            .copied()
            .unwrap_or_default()
    }

    /// 按目录 owner 给出的明确映射回填旧记录的 Agent 身份；幂等、单事务。
    ///
    /// 应在结构升级完成、权威目录载入之后且 `start`/任何生产者接入之前调用。无法确定的
    /// 旧记录不在映射里，保持 `NULL`；已归属给其他 Agent 的 thread 使整批回滚并显式报错。
    pub(crate) async fn backfill_agent_identity(
        &self,
        mappings: &[ThreadAgentMapping],
    ) -> Result<usize> {
        let backfill = identity::backfill(&self.writer.db, mappings).await?;
        let exhausted = {
            let mut progress = self.writer.progress();
            progress.update_agent_commits(&backfill.agents, backfill.revision);
            progress.invalidate_costs(backfill.sessions.iter().map(String::as_str))
        };
        self.writer.wake_observation_exhaustion(exhausted);
        self.writer
            .wake_cost_sessions(backfill.sessions.iter().map(String::as_str));
        if !backfill.sessions.is_empty() {
            self.writer
                .materials
                .send_modify(|progress| progress.versions.costs += 1);
        }
        Ok(backfill.updated)
    }

    /// 写入器是否已封闭准入；受理失败后据此区分"关闭"与"队列满"。
    pub(crate) fn is_stopping(&self) -> bool {
        self.writer.stopping.load(Ordering::Acquire)
    }

    /// 该 Agent 是否已被永久删除；删除屏障与受理在同一队列锁语义下线性化，迟到的
    /// 统计不得复活它。
    pub(crate) fn is_agent_deleted(&self, agent: &CallAgentKey) -> bool {
        deleted_agent(&self.writer, agent)
    }

    /// 一个 Agent 的完整已提交材料：身份存在性、累计用量、费用与最近终态。
    ///
    /// 四项在同一个读事务内得到，快照的金额与 revision 因此来自同一次提交切面；
    /// 身份不存在的 Agent 返回 `exists == false`，由服务层区分 NotFound 与空快照。
    pub(crate) async fn read_agent_material(&self, agent: &CallAgentKey) -> Result<AgentMaterial> {
        self.read_agent_material_for_thread(agent, None).await
    }

    pub(crate) async fn read_agent_material_for_thread(
        &self,
        agent: &CallAgentKey,
        thread_id: Option<&str>,
    ) -> Result<AgentMaterial> {
        let tx = self.reads.begin().await?;
        let exists = agent_read::exists(&tx, agent).await?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(thread) = thread_id
            && let Some(control) =
                self.take_read_control(ReadControlScope::Thread(thread.to_owned()))
        {
            Self::apply_read_control(control).await?;
        }
        let (totals, cost, committed_revision, cost_source_gap) =
            cost_material::read_agent_aggregate(&tx, agent).await?;
        let completed = if exists {
            agent_read::read_agent_completed_sample(&tx, agent).await?
        } else {
            None
        };
        let latest_acp_generation = if exists && totals.has_internal_api_calls() {
            agent_read::read_latest_acp_generation(&tx, agent).await?
        } else {
            None
        };
        let persisted_gaps = gaps::read_agent_gaps(&tx, agent).await?;
        let native_thread_usage = match thread_id {
            Some(thread) => Some(Arc::new(native::read_thread_usage(&tx, thread).await?)),
            None => None,
        };
        tx.commit().await?;
        let current = self.writer.progress().gap_records.snapshot_for_read(agent);
        let admission_gaps = gaps::merge_gap_snapshots(persisted_gaps, current);
        let (totals, usage_overflow) = totals.snapshot_with_gap(!admission_gaps.is_empty());
        Ok(AgentMaterial {
            exists,
            totals,
            usage_overflow,
            cost_source_gap,
            committed_revision,
            native_thread_usage,
            cost,
            completed,
            latest_acp_generation,
            gaps_stale: false,
            admission_gaps,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_thread_read_control(&self, thread: &str, control: CallReadControl) {
        self.read_controls
            .lock()
            .unwrap()
            .insert(ReadControlScope::Thread(thread.to_owned()), control);
    }

    #[cfg(test)]
    pub(crate) fn set_history_read_control(&self, agent: CallAgentKey, control: CallReadControl) {
        self.read_controls
            .lock()
            .unwrap()
            .insert(ReadControlScope::History(agent), control);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn take_read_control(&self, scope: ReadControlScope) -> Option<CallReadControl> {
        self.read_controls.lock().unwrap().remove(&scope)
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn apply_read_control(control: CallReadControl) -> Result<()> {
        match control {
            CallReadControl::Fail => bail!("injected call statistics read failure"),
            CallReadControl::Pause { entered, resume } => {
                entered.cancel();
                resume.cancelled().await;
            }
        }
        Ok(())
    }

    /// Keyset 历史页；同一读事务内归并账本与遗留估算。
    #[cfg(test)]
    pub(crate) async fn read_agent_history(
        &self,
        agent: &CallAgentKey,
        cursor: Option<&crate::HistoryCursor>,
        limit: u32,
    ) -> Result<Vec<AgentHistoryRow>> {
        Ok(self
            .read_agent_history_filtered(agent, cursor, limit, false, None)
            .await?
            .0)
    }

    /// Keyset history page with optional `missing_only` and `field` diagnostic filters.
    pub(crate) async fn read_agent_history_filtered(
        &self,
        agent: &CallAgentKey,
        cursor: Option<&crate::HistoryCursor>,
        limit: u32,
        missing_only: bool,
        field: Option<crate::UsageField>,
    ) -> Result<(Vec<AgentHistoryRow>, bool)> {
        let tx = self.reads.begin().await?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(control) = self.take_read_control(ReadControlScope::History(agent.clone())) {
            agent_read::exists(&tx, agent).await?;
            Self::apply_read_control(control).await?;
        }
        let result =
            agent_read::read_agent_history_filtered(&tx, agent, cursor, limit, missing_only, field)
                .await?;
        tx.commit().await?;
        Ok(result)
    }

    /// 四张身份表中仍无归属的 thread，供启动期按目录映射回填。
    pub(crate) async fn read_unattributed_threads(&self) -> Result<Vec<String>> {
        agent_read::read_unattributed_threads(&self.writer.db).await
    }

    /// 尽力入队；生产写端只经带结果的 `admit_mutation`，这里只服务测试夹具的
    /// [`Self::record_effect`]。
    #[cfg(test)]
    fn enqueue_best_effort(&self, mutation: CallMutation) {
        let _ = self.admit_mutation(mutation);
    }

    /// 同步受理一次计费观察并把其 ticket 交回调用方。
    ///
    /// 受理只入队、不等待 durability。队列满或写入器停机时返回错误，
    /// 调用方记录统计缺口而不阻塞 Thread 执行。
    #[cfg(any(test, feature = "benchmarks"))]
    pub fn admit_billing(
        &self,
        root_thread_id: &str,
        thread_id: &str,
        billing: &InferenceBillingRecord,
        status: CallStatus,
        retention: CallRetention,
    ) -> Result<u64> {
        let record = event::billing_record(root_thread_id, thread_id, retention, billing, status);
        self.admit_billing_record(record)
    }

    #[cfg(any(test, feature = "benchmarks"))]
    fn admit_billing_record(&self, record: CallLogRecord) -> Result<u64> {
        if self.writer.stopping.load(Ordering::Acquire) {
            record_statistics_gap(&self.writer, "call writer is stopping".to_owned());
            bail!("call writer is stopping");
        }
        let record = PreparedRecord::new(record)?;
        #[cfg(feature = "benchmarks")]
        {
            self.writer
                .observation
                .increment(observation::Metric::BillingEncode);
            self.writer
                .observation
                .increment(observation::Metric::LogRecordEncode);
        }
        self.admit_mutation(CallMutation::Billing(Box::new(record)))
    }

    /// Stop accepting statistics without waiting for the optional projection to drain.
    pub fn stop_best_effort(&self) {
        self.seal_writer();
    }

    #[cfg(any(test, feature = "benchmarks", feature = "test-support"))]
    pub async fn session_cost_rollups(&self) -> Result<Vec<SessionCostRollup>> {
        #[cfg(feature = "benchmarks")]
        self.writer
            .observation
            .increment(observation::Metric::SummaryReadSql);
        let tx = self.reads.begin().await?;
        let rollups = summary::read_session_rollups(&tx).await?;
        tx.commit().await?;
        Ok(rollups)
    }

    /// 历史与汇总消费同一有界 SQL 材料，不读取或锁定 JSONL。
    #[cfg(any(test, feature = "benchmarks"))]
    pub async fn recent_performance_samples(
        &self,
        limit: u32,
    ) -> Result<Vec<PerformanceSampleRow>> {
        #[cfg(feature = "benchmarks")]
        {
            self.writer.observation.recent_read_started();
            self.writer
                .observation
                .increment(observation::Metric::RecentIndexSql);
        }
        performance::read_history(&self.reads, limit).await
    }

    pub async fn read_cost_query(
        &self,
        query: &crate::CostQuery<'_>,
    ) -> Result<crate::CostProjection> {
        let tx = self.reads.begin().await?;
        let mut projection = summary::query_costs(&tx, query).await?;
        tx.commit().await?;
        projection.health.statistics_gap |= self.statistics_gap();
        projection.health.statistics_pending = self.admitted_ticket() > self.processed_ticket();
        Ok(projection)
    }

    pub async fn read_session_cost_rollup(
        &self,
        session_id: Option<&pl_protocol::SessionId>,
    ) -> Result<SessionCostRollupRead> {
        #[cfg(feature = "benchmarks")]
        self.writer
            .observation
            .increment(observation::Metric::SummaryReadSql);
        let tx = self.reads.begin().await?;
        let rollup = summary::read_session_rollup(&tx, session_id).await?;
        tx.commit().await?;
        Ok(rollup)
    }

    pub(crate) async fn read_performance_statistics(&self) -> Result<PerformanceStatisticsRead> {
        let tx = self.reads.begin().await?;
        #[cfg(feature = "benchmarks")]
        {
            self.writer.observation.recent_read_started();
            self.writer
                .observation
                .increment(observation::Metric::RecentIndexSql);
            self.writer
                .observation
                .increment(observation::Metric::PerformanceSummarySql);
        }
        let history = performance::read_history(&tx, PERFORMANCE_SAMPLE_LIMIT as u32).await?;
        let (summary, native_summary) = performance::read_summary(&tx).await?;
        tx.commit().await?;
        Ok(PerformanceStatisticsRead {
            history,
            summary,
            native_summary,
        })
    }
}

#[cfg(test)]
fn attempt_status(outcome: &AttemptOutcome) -> CallStatus {
    match outcome {
        AttemptOutcome::Running => CallStatus::Running,
        AttemptOutcome::Interrupted => CallStatus::Interrupted,
        AttemptOutcome::Committed(_) => CallStatus::Committed,
        AttemptOutcome::Cancelled { .. } => CallStatus::Cancelled,
        AttemptOutcome::Failed(_) => CallStatus::Failed,
        AttemptOutcome::Rejected { .. } => CallStatus::Rejected,
    }
}

#[cfg(test)]
fn outcome_usage(outcome: &AttemptOutcome) -> Option<&ModelUsage> {
    match outcome {
        AttemptOutcome::Running | AttemptOutcome::Interrupted => None,
        AttemptOutcome::Committed(output) | AttemptOutcome::Rejected { output, .. } => {
            Some(&output.usage)
        }
        AttemptOutcome::Failed(error) => Some(&error.usage),
        AttemptOutcome::Cancelled { result } => Some(match result {
            Ok(output) => &output.usage,
            Err(error) => &error.usage,
        }),
    }
}

fn opt_i64(value: u64) -> Option<i64> {
    i64::try_from(value).ok()
}

fn statement(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Sqlite, sql, values)
}

fn integer(value: u64) -> Result<i64> {
    value
        .try_into()
        .map_err(|_| anyhow::anyhow!("call write sequence exceeds SQLite range"))
}

#[cfg(test)]
mod agent_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
pub(crate) use test_support::native_call_fixture;
#[cfg(test)]
mod storage_fault_tests;
