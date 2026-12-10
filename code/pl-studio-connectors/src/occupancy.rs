//! Bot occupancy task owner: retained admission, budgets, completion and drain.
use crate::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::task::JoinSet;

/// 同时存在的占用任务上限，覆盖等待登记与执行中的任务。
pub const OCCUPANCY_TASK_LIMIT: usize = 32;
/// owner 额外冻结文本的并发总预算（UTF-8 字节）。它不是进程内存上限，也不代表任意
/// 合法 FRB/配置请求必然放得下；只限制本 owner 允许同时冻结的材料。
pub const OCCUPANCY_TEXT_BYTES: usize = 64 * 1024 * 1024;

pub struct OccupancyTasks {
    tasks: Mutex<JoinSet<()>>,
    slots: Arc<Semaphore>,
    text: Arc<Semaphore>,
    /// 已观察到的任务资源异常事实。取出 `JoinError` 的当刻写入，保留到排空并完成真实
    /// 发布之后才消费；中途取消或后继等待都不能抹掉。
    abnormal: AtomicBool,
}

/// 一个受管任务持有的预算：注册时取得的 permit，加上任务内按需追加的受检文本额度。
/// 只服务本 owner 的计权，不是通用资源框架。
pub struct OccupancyBudget {
    _slot: OwnedSemaphorePermit,
    _text: OwnedSemaphorePermit,
}

impl Default for OccupancyTasks {
    fn default() -> Self {
        Self {
            tasks: Mutex::new(JoinSet::new()),
            slots: Arc::new(Semaphore::new(OCCUPANCY_TASK_LIMIT)),
            text: Arc::new(Semaphore::new(OCCUPANCY_TEXT_BYTES)),
            abnormal: AtomicBool::new(false),
        }
    }
}

impl OccupancyTasks {
    /// 在 registry 短锁内登记任务：预算在等锁之前取得，封口在等锁之前快拒、持锁后再核，
    /// 与 [`Self::drain`] 共用同一封口边界。返回的接收端由调用方在锁外等待。
    ///
    /// `text_bytes` 是调用方在首次持久写之前冻结的全部必要文本上界；单项本身放不进
    /// 总预算时属于不可重试的资源错误，不能混同“并发暂满”的可重试背压。
    pub async fn register<T, F, Fut, S, P>(
        &self,
        is_sealed: S,
        on_exit: P,
        text_bytes: u32,
        work: F,
    ) -> Result<oneshot::Receiver<Result<T, FeishuError>>, FeishuError>
    where
        T: Send + 'static,
        F: FnOnce(OccupancyBudget) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, FeishuError>> + Send + 'static,
        S: Fn() -> bool,
        P: FnOnce() + Send + 'static,
    {
        if is_sealed() {
            return Err(sealed_error());
        }
        if text_bytes as usize > OCCUPANCY_TEXT_BYTES {
            return Err(freeze_budget_error());
        }
        // 预算覆盖等待登记：permit 随任务终态归还；未登记就返回时由作用域归还。
        let Ok(slot) = self.slots.clone().try_acquire_owned() else {
            return Err(capacity_error());
        };
        let Ok(bytes) = self.text.clone().try_acquire_many_owned(text_bytes) else {
            return Err(capacity_error());
        };
        let (done, result) = oneshot::channel();
        let mut tasks = self.tasks.lock().await;
        if is_sealed() {
            return Err(sealed_error());
        }
        reap_finished(&mut tasks, &self.abnormal);
        tasks.spawn(async move {
            let budget = OccupancyBudget {
                _slot: slot,
                _text: bytes,
            };
            // 任务内 guard：正常结束与 panic 展开都会请求一次按真库重建。
            // 它只保证本任务离开时发起重建，不证明数据库 offload 已结束。
            let _publish = PublishOnExit(Some(on_exit));
            let outcome = work(budget).await;
            // 调用方已离开时发送失败：落盘与发布责任由本任务完成，
            // 既不把“没人等回执”当成功，也不因此丢弃已完成的写入事实。
            let _ = done.send(outcome);
        });
        Ok(result)
    }

    /// 收束所有在途占用任务。集合始终留在 owner 内：把它取出到局部再等待，
    /// 关闭 future 被取消时会连同句柄一起丢失。这里的锁是关闭封口边界，
    /// 持锁期间只有任务收束、没有登记；被取消时 guard 释放锁而句柄仍在 owner 中，
    /// 可由下一次关闭接续。
    pub async fn drain(&self) {
        let mut tasks = self.tasks.lock().await;
        while let Some(joined) = tasks.join_next().await {
            // 取出当刻即落 owner 持久事实：后续等待其他句柄、发布或取消都抹不掉。
            if joined.is_err() {
                self.abnormal.store(true, Ordering::SeqCst);
                tracing::warn!("a bot occupancy task terminated abnormally");
            }
        }
    }

    /// 排空并完成真实发布之后消费一次异常事实。调用点在发布之后没有额外 await，
    /// 因此不会出现“先抹掉错误再等 I/O”的窗口。
    pub fn take_abnormal(&self) -> Result<(), FeishuError> {
        if self.abnormal.swap(false, Ordering::SeqCst) {
            return Err(FeishuError::new(
                FeishuErrorKind::Unavailable,
                "bot occupancy task terminated abnormally",
                true,
                None,
            ));
        }
        Ok(())
    }
}

/// 已终态句柄只在这里回收一次。失败只留安全的固定诊断，
/// 不把 panic 原文或请求内容写进日志与诊断。
fn reap_finished(tasks: &mut JoinSet<()>, abnormal: &AtomicBool) {
    while let Some(joined) = tasks.try_join_next() {
        if joined.is_err() {
            abnormal.store(true, Ordering::SeqCst);
            tracing::warn!("a finished bot occupancy task terminated abnormally");
        }
    }
}

struct PublishOnExit<P: FnOnce()>(Option<P>);

impl<P: FnOnce()> Drop for PublishOnExit<P> {
    fn drop(&mut self) {
        if let Some(publish) = self.0.take() {
            publish();
        }
    }
}

fn sealed_error() -> FeishuError {
    FeishuError::new(
        FeishuErrorKind::Unavailable,
        "bot runtime is sealed",
        true,
        None,
    )
}

/// 暂时没有容量：安全背压，调用方可重试。
fn capacity_error() -> FeishuError {
    FeishuError::new(
        FeishuErrorKind::Unavailable,
        "bot occupancy budget is full",
        true,
        None,
    )
}

/// 单项无法放入冻结总预算或计权溢出：首次持久写前的资源错误，提示本机调整材料。
pub fn freeze_budget_error() -> FeishuError {
    FeishuError::new(
        FeishuErrorKind::Unavailable,
        "bot occupancy freeze budget cannot hold the required input; reduce local material and retry",
        false,
        None,
    )
}

/// 冻结文本计权：按“字段 UTF-8 字节 × 该任务内同时存活的 owned 副本峰值”受检求和。
///
/// 副本峰值由调用方按真实阶段列明：冻结结构本身、操作记录副本、Studio 交回的身份，
/// 以及 `storage` 用 `.clone()/.to_string()` 构造、与原值同时跨 await 存活的 SQL 参数。
/// 这是本 owner 自己的领域计权，不是通用内存框架，也不代表进程总内存上限。
pub fn counted_text_bytes<'a>(
    fields: impl IntoIterator<Item = (&'a str, usize)>,
) -> Result<usize, FeishuError> {
    counted_extra_bytes(
        0,
        fields
            .into_iter()
            .map(|(field, copies)| (field.len(), copies)),
    )
}

/// 在已有计权上追加派生材料（`(字节, 副本数)`）的受检求和；溢出即视为放不下。
pub fn counted_extra_bytes(
    base: usize,
    items: impl IntoIterator<Item = (usize, usize)>,
) -> Result<usize, FeishuError> {
    let mut total = base;
    for (bytes, copies) in items {
        let weighted = bytes.checked_mul(copies).ok_or_else(freeze_budget_error)?;
        total = total
            .checked_add(weighted)
            .ok_or_else(freeze_budget_error)?;
    }
    Ok(total)
}
