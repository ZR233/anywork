//! write-behind 队列与后台 writer task 的共享状态及对外句柄。

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::studio_store::StudioStorage;
use crate::studio_store::directory::DirectoryDelta;
use crate::worktree_lease::WorktreeLease;
use pl_protocol::PureError;
use pl_studio_protocol::persistence_types::{PersistenceState, PersistenceStateSnapshot};

use super::queue::{QueuedMutation, queue_directory, queue_worktree_lease, try_coalesce_directory};
use super::state::update_healthy_state;
use super::store_error;
use super::worker::{SqliteBatchCommit, supervise_writer};

pub(super) struct WriterShared {
    pub(super) store: StudioStorage,
    pub(super) queue: Mutex<DirectoryQueue>,
    /// 已从 queue 取出、但尚未 durable 的 typed mutation 副本。
    ///
    /// worker panic 时 supervisor 把它原序放回 queue；热状态从不依赖 worker
    /// 局部变量保存唯一一份待写事实。
    pub(super) inflight: Mutex<VecDeque<QueuedMutation>>,
    /// 入队方唤醒 writer。
    pub(super) work_notify: Notify,
    /// 单调受理 ticket；每次入队 `fetch_add(1)`。
    pub(super) admitted_ticket: AtomicU64,
    /// 已 durable 的最高连续 ticket；只在批次成功提交后前进。
    pub(super) durable_ticket: watch::Sender<u64>,
    pub(super) state: watch::Sender<PersistenceStateSnapshot>,
    pub(super) retry_notify: Notify,
    pub(super) stopping: AtomicBool,
    /// 正在等待固定 ticket 的显式 flush 请求数。
    ///
    /// 大于 0 时 writer 跳过空闲批量去抖、立即取批落库；等待方在开始等待前先自增再唤醒
    /// writer，返回或取消时由 guard 自减，因此没有任何人等待时后台写入仍按
    /// `FLUSH_INTERVAL` 合并。
    pub(super) flush_waiters: AtomicUsize,
}

#[derive(Default)]
pub(super) struct DirectoryQueue {
    pub(super) entries: VecDeque<QueuedMutation>,
    pub(super) cuts: BTreeSet<u64>,
}

/// An admitted prefix in one directory writer incarnation.
#[derive(Debug, Clone)]
pub struct DirectoryWriteTarget {
    owner: std::sync::Weak<WriterShared>,
    ticket: u64,
}

impl DirectoryWriteTarget {
    pub fn ticket(&self) -> u64 {
        self.ticket
    }
}

/// The directory transaction committed at least the prefix named by this receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryWriteReceipt {
    pub through_ticket: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum DirectoryWriteError {
    #[error("directory target belongs to another writer")]
    WrongOwner,
    #[error(transparent)]
    Persistence(#[from] PureError),
}

/// 一次显式固定 ticket 等待的登记。
///
/// drop 时撤销请求：等待方返回或整个 future 被取消（例如观察 worker 被 abort）后，
/// writer 立刻恢复空闲去抖，不会因为遗留计数而永久按“有人等待”处理后台写入。
struct PendingFlushRequest<'a> {
    shared: &'a WriterShared,
}

impl Drop for PendingFlushRequest<'_> {
    fn drop(&mut self) {
        self.shared.flush_waiters.fetch_sub(1, Ordering::AcqRel);
    }
}

/// write-behind 队列与后台 writer task 的共享句柄。
///
/// task 惰性启动：第一次 enqueue/flush 时创建；`shutdown` 排空队列并等待
/// task 退出。clone 共享同一队列与 task。
#[derive(Clone)]
pub struct ThreadWriteBehindWriter {
    shared: Arc<WriterShared>,
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
    pending_commits: Arc<AtomicUsize>,
}

impl ThreadWriteBehindWriter {
    pub fn new(store: StudioStorage) -> Self {
        let (durable_ticket, _) = watch::channel(0u64);
        let (state, _) = watch::channel(PersistenceStateSnapshot::default());
        Self {
            shared: Arc::new(WriterShared {
                store,
                queue: Mutex::default(),
                inflight: Mutex::new(VecDeque::new()),
                work_notify: Notify::new(),
                admitted_ticket: AtomicU64::new(0),
                durable_ticket,
                state,
                retry_notify: Notify::new(),
                stopping: AtomicBool::new(false),
                flush_waiters: AtomicUsize::new(0),
            }),
            task: Arc::new(Mutex::new(None)),
            pending_commits: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// 当前尚未落库的 pending commit 数。
    pub fn pending_commit_count(&self) -> usize {
        self.pending_commits.load(Ordering::Acquire)
    }

    /// 当前已受理的最高 ticket；`flush_through` 的目标上界。
    pub fn admitted_ticket(&self) -> u64 {
        self.shared.admitted_ticket.load(Ordering::Acquire)
    }

    /// 已 durable 的最高连续 ticket；诊断用的真实保存水位。
    pub fn saved_watermark(&self) -> u64 {
        *self.shared.durable_ticket.borrow()
    }

    pub fn state_snapshot(&self) -> PersistenceStateSnapshot {
        self.with_state_snapshot(Clone::clone)
    }

    /// Keep the directory writer's publication stable while capturing dependent health facts.
    pub fn with_state_snapshot<T>(&self, read: impl FnOnce(&PersistenceStateSnapshot) -> T) -> T {
        read(&self.shared.state.borrow())
    }

    pub fn subscribe_state(&self) -> watch::Receiver<PersistenceStateSnapshot> {
        self.shared.state.subscribe()
    }

    /// 跳过当前退避等待并立即重试队首批次；不丢弃任何待落库事实。
    pub fn retry_now(&self) {
        if self.pending_commit_count() > 0 && self.task_is_none() {
            self.shared.stopping.store(false, Ordering::Release);
        }
        self.ensure_task();
        self.shared.retry_notify.notify_one();
        self.shared.work_notify.notify_one();
    }

    /// 登记已提交目录事实；不检查保存健康或队列容量。
    pub fn record_directory(&self, delta: DirectoryDelta) {
        self.admit_directory(delta, false);
    }

    /// Record this mutation and freeze its actual queue position in the same critical section.
    /// An empty delta transfers no persistence obligation.
    pub fn record_directory_target(&self, delta: DirectoryDelta) -> Option<DirectoryWriteTarget> {
        self.admit_directory(delta, true)
    }

    fn admit_directory(&self, delta: DirectoryDelta, freeze: bool) -> Option<DirectoryWriteTarget> {
        if delta.is_empty() {
            return None;
        }
        self.ensure_task();
        let mut queue = self.lock_queue_shared();
        let coalesced = queue
            .entries
            .back()
            .is_some_and(|tail| !queue.cuts.contains(&tail.ticket()))
            && try_coalesce_directory(&mut queue.entries, &delta);
        let ticket = if coalesced {
            queue
                .entries
                .back()
                .expect("coalesced a directory queue entry")
                .ticket()
        } else {
            let ticket = self.next_ticket();
            queue.entries.push_back(queue_directory(ticket, delta));
            self.record_visible_commit();
            ticket
        };
        let target = freeze.then(|| self.freeze_queue_position(&mut queue, ticket));
        drop(queue);
        if !coalesced {
            update_healthy_state(&self.shared, self.pending_commit_count());
        }
        self.shared.work_notify.notify_one();
        target
    }

    pub fn record_worktree_lease(&self, lease: WorktreeLease) -> u64 {
        self.admit_worktree_lease(lease, || (), false).0
    }

    /// Register the lease and freeze its actual queue position, without waiting for later writes.
    pub fn record_worktree_lease_target(&self, lease: WorktreeLease) -> DirectoryWriteTarget {
        self.admit_worktree_lease(lease, || (), true)
            .1
            .expect("requested the lease target")
    }

    fn admit_worktree_lease(
        &self,
        lease: WorktreeLease,
        before_enqueue: impl FnOnce(),
        freeze: bool,
    ) -> (u64, Option<DirectoryWriteTarget>) {
        self.ensure_task();
        let mut queue = self.lock_queue_shared();
        let ticket = self.next_ticket();
        before_enqueue();
        queue.entries.push_back(queue_worktree_lease(ticket, lease));
        self.record_visible_commit();
        let target = freeze.then(|| self.freeze_queue_position(&mut queue, ticket));
        drop(queue);
        update_healthy_state(&self.shared, self.pending_commit_count());
        self.shared.work_notify.notify_one();
        (ticket, target)
    }

    /// 持久化已进入 Blocked 时，flush 立即返回诊断；瞬时故障则继续等待自动恢复。
    fn blocked_result(&self) -> Result<(), PureError> {
        match &self.state_snapshot().state {
            PersistenceState::Blocked(state) => Err(store_error(format!(
                "write-behind writer blocked: {}",
                state.error.message
            ))),
            PersistenceState::Ready(_)
            | PersistenceState::Flushing(_)
            | PersistenceState::Degraded(_)
            | PersistenceState::Recovering(_) => Ok(()),
        }
    }

    /// Freeze the admitted prefix without sealing the writer or including later directory changes.
    pub fn freeze_write_target(&self) -> DirectoryWriteTarget {
        let mut queue = self.lock_queue_shared();
        self.freeze_queue_position(&mut queue, self.admitted_ticket())
    }

    fn freeze_queue_position(
        &self,
        queue: &mut DirectoryQueue,
        ticket: u64,
    ) -> DirectoryWriteTarget {
        if ticket > self.saved_watermark() {
            queue.cuts.insert(ticket);
        }
        DirectoryWriteTarget {
            owner: Arc::downgrade(&self.shared),
            ticket,
        }
    }

    /// Wait outside the admission lock for the real transaction, not queue emptiness.
    pub async fn flush_write_target(
        &self,
        target: &DirectoryWriteTarget,
    ) -> Result<DirectoryWriteReceipt, DirectoryWriteError> {
        if !target.owner.ptr_eq(&Arc::downgrade(&self.shared)) {
            return Err(DirectoryWriteError::WrongOwner);
        }
        self.flush_through(target.ticket).await?;
        Ok(DirectoryWriteReceipt {
            through_ticket: target.ticket,
        })
    }

    /// 等待当前已受理的全部 pending commit 完成落库。
    pub async fn flush(&self) -> Result<(), PureError> {
        let target = self.freeze_write_target();
        self.flush_through(target.ticket).await
    }

    /// 只等待调用时固定的目标 ticket 变为 durable，不等待整个系统空闲。
    pub async fn flush_through(&self, target: u64) -> Result<(), PureError> {
        if target == 0 || *self.shared.durable_ticket.borrow() >= target {
            return Ok(());
        }
        if let Err(error) = self.blocked_result() {
            return (self.saved_watermark() >= target)
                .then_some(())
                .ok_or(error);
        }
        if self.shared.stopping.load(Ordering::Acquire) {
            return self.await_stopping_drain(target).await;
        }
        if self.task_is_none() {
            return Err(store_error(format!(
                "write-behind writer is not running for ticket {target}"
            )));
        }
        // 显式固定 ticket 等待：登记请求并唤醒 writer，让它跳过空闲批量去抖立即取批。
        let _request = self.request_flush();
        // Durability alone cannot end this wait: a terminal `Blocked` health transition keeps the
        // durable sequence unchanged, so the waiter has to observe health as well. Health is
        // subscribed before the first check, so a `Blocked` published before that check is reported
        // by `blocked_result()` and one published after it wakes `health.changed()`; either way the
        // fixed ticket wait returns the real diagnostic instead of waiting for progress that a
        // blocked ticket can never make. Transient `Degraded`/`Recovering` states stay non-fatal.
        let mut progress = self.shared.durable_ticket.subscribe();
        let mut health = self.shared.state.subscribe();
        loop {
            if *progress.borrow_and_update() >= target {
                return Ok(());
            }
            if let Err(error) = self.blocked_result() {
                return (self.saved_watermark() >= target)
                    .then_some(())
                    .ok_or(error);
            }
            if self.shared.stopping.load(Ordering::Acquire) {
                return self.await_stopping_drain(target).await;
            }
            if self.task_is_none() {
                return Err(store_error(format!(
                    "write-behind writer stopped before ticket {target}"
                )));
            }
            tokio::select! {
                changed = progress.changed() => {
                    changed.map_err(|_| store_error("write-behind durability channel closed"))?;
                }
                changed = health.changed() => {
                    changed.map_err(|_| store_error("write-behind health channel closed"))?;
                }
            }
        }
    }

    /// 登记一次显式固定 ticket 等待，并唤醒 writer 处理已受理批次。
    ///
    /// 必须先自增计数再唤醒：writer 每次循环都重新读取该计数，因此“请求 → 立即取批”
    /// 不受读取压力与进入等待之间的竞态影响；`PendingFlushRequest` 在等待结束时撤销。
    fn request_flush(&self) -> PendingFlushRequest<'_> {
        self.shared.flush_waiters.fetch_add(1, Ordering::AcqRel);
        self.shared.work_notify.notify_one();
        PendingFlushRequest {
            shared: &self.shared,
        }
    }

    /// 尝试排空并停止；保存失败返回错误并保留事实。
    pub async fn shutdown(&self) -> Result<(), PureError> {
        self.shared.stopping.store(true, Ordering::Release);
        self.shared.work_notify.notify_one();
        self.shared.retry_notify.notify_one();
        let task = self.task.lock().expect("writer task lock").take();
        if let Some(task) = task {
            task.await
                .map_err(|error| store_error(format!("write-behind supervisor failed: {error}")))?;
        }
        self.blocked_result()?;
        if self.pending_commit_count() != 0 {
            return Err(store_error(format!(
                "write-behind writer stopped with {} pending commits",
                self.pending_commit_count()
            )));
        }
        Ok(())
    }

    async fn await_stopping_drain(&self, target: u64) -> Result<(), PureError> {
        let mut progress = self.shared.state.subscribe();
        let mut durability = self.shared.durable_ticket.subscribe();
        loop {
            if *durability.borrow_and_update() >= target {
                return Ok(());
            }
            if let Err(error) = self.blocked_result() {
                return (self.saved_watermark() >= target)
                    .then_some(())
                    .ok_or(error);
            }
            if self.pending_commit_count() == 0 {
                return Err(store_error(format!(
                    "write-behind writer stopped before ticket {target}"
                )));
            }
            if self.task_is_none() {
                return Err(store_error(
                    "write-behind writer is stopping with unsaved facts",
                ));
            }
            tokio::select! {
                changed = progress.changed() => {
                    changed.map_err(|_| store_error("write-behind shutdown progress channel closed"))?;
                }
                changed = durability.changed() => {
                    changed.map_err(|_| store_error("write-behind shutdown durability channel closed"))?;
                }
            }
        }
    }

    fn lock_queue_shared(&self) -> std::sync::MutexGuard<'_, DirectoryQueue> {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn task_is_none(&self) -> bool {
        self.task.lock().expect("writer task lock").is_none()
    }

    fn next_ticket(&self) -> u64 {
        self.shared
            .admitted_ticket
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    fn ensure_task(&self) {
        let mut task = self.task.lock().expect("writer task lock");
        if task.as_ref().is_none_or(JoinHandle::is_finished) {
            if self.shared.stopping.load(Ordering::Acquire) {
                return;
            }
            let shared = self.shared.clone();
            let pending = self.pending_commits.clone();
            *task = Some(tokio::spawn(supervise_writer(
                shared,
                pending,
                SqliteBatchCommit,
            )));
        }
    }

    /// 必须在持有队列锁、且 commit 已经入队后调用。这样 writer 只有在计数
    /// 更新后才能观察并取走该 commit，避免从零计数递减下溢。
    fn record_visible_commit(&self) {
        self.pending_commits.fetch_add(1, Ordering::AcqRel);
    }
}

/// Admission-order probes for the FIFO guarantee tests; no production caller uses them.
#[cfg(feature = "test-support")]
impl ThreadWriteBehindWriter {
    #[doc(hidden)]
    pub fn state_subscriber_count_for_test(&self) -> usize {
        self.shared.state.receiver_count()
    }

    /// Admits one lease while `before_enqueue` runs under the same queue lock that assigns its
    /// ticket, so tests can interleave a competing admission exactly at that point.
    #[doc(hidden)]
    pub fn admit_worktree_lease_with_hook(
        &self,
        lease: WorktreeLease,
        before_enqueue: impl FnOnce(),
    ) -> u64 {
        self.admit_worktree_lease(lease, before_enqueue, false).0
    }

    /// Whether some admission currently holds the queue lock.
    #[doc(hidden)]
    pub fn queue_lock_is_held_for_test(&self) -> bool {
        self.shared.queue.try_lock().is_err()
    }

    /// Queued tickets in FIFO order.
    #[doc(hidden)]
    pub fn queued_tickets_for_test(&self) -> Vec<u64> {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entries
            .iter()
            .map(QueuedMutation::ticket)
            .collect()
    }
}

#[cfg(feature = "test-support")]
#[path = "test_support.rs"]
pub mod test_support;
