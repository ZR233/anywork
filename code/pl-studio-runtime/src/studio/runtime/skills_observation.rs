//! 按 workspace 观察 Skills 的完整权威状态；仅提供 Rust 候选，不声明跨层接线。
//!
//! 复用既有产品 Signal 和 Skills Owner，不使用内容变化专用的工具刷新 watcher。
//! 外部文件变化仍须由既有显式发现流程采用，本观察不扫描或监听文件。

use anyhow::Result;
use pl_bus::{Signal, Subscription};
use pl_lifecycle::CancellationToken;
use pl_observation::{ObservationGate, PullStep};

use super::skill_catalog::SkillCatalogRuntime;
use crate::studio::product_event_bus::ProductEventBus;
use crate::{
    StudioError, StudioErrorCode, StudioProductTopic, StudioResult, StudioSkillsStateSnapshot,
};

/// 一个 workspace 的完整 Skills 帧，包括无 payload 的状态及 last-known value。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsFrame {
    /// 与 Skills Owner 同次生产构造的 StudioRuntime 的真实 epoch。
    pub owner_epoch: String,
    /// 从本帧 `snapshot.state.revision()` 取得，不是 catalog 内容版本。
    pub revision: u64,
    /// workspace 身份和完整领域状态；Uninitialized / Failed 不表示 Deleted。
    ///
    /// Uninitialized 时间表示 Owner 初始化基线，不是 workspace 创建时间。
    pub snapshot: StudioSkillsStateSnapshot,
}

/// 单在途 reader；共享既有 Owner，不创建 workspace 缓存项或独立状态事实。
///
/// 本对象不实现 Clone。调用方可共享一个句柄，但所有 next 仍经过同一个 Gate。
/// 持有的 Owner clone 共享原状态及其依赖，可能延长资源存活；它不重建 Owner。
pub struct SkillsObservation {
    skills: SkillCatalogRuntime,
    workspace_id: String,
    owner_epoch: String,
    gate: ObservationGate<Subscription<(), Signal>, Option<u64>>,
}

impl SkillsObservation {
    /// 只能由同一 StudioRuntime 提供其 Skills、产品通知、epoch 和读者取消令牌。
    ///
    /// `workspace_id` 原样用于登记和查询，不改写、推导或另外生成资源身份。
    /// 未知 workspace 仍交付 Uninitialized，登记与读取均不插入 Skills map。
    pub(super) fn open(
        skills: SkillCatalogRuntime,
        events: &ProductEventBus,
        workspace_id: String,
        owner_epoch: String,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> StudioResult<Self> {
        // 先登记；首次 next 在 Gate 内 mark_current，然后才读取 Owner。
        let signal = events.subscribe_topic_signal(&StudioProductTopic::Skills {
            workspace_id: workspace_id.clone(),
        })?;
        Ok(Self {
            skills,
            workspace_id,
            owner_epoch,
            gate: ObservationGate::open(signal, None, cancellation.child_token())
                .with_runtime_cancellation(runtime_cancellation),
        })
    }

    /// 成功登记的 Skills 资源键；与每次 Owner read 使用同一原始值。
    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    /// 首次返回基线，此后交付新状态 revision；中间变化可以合并。
    ///
    /// Failed / Degraded / Stale 都是完整领域值，不转成查询错误或空集合。
    /// 并发 next 返回可 downcast 的 Busy；关闭或任一取消返回 Ok(None)。
    /// Gate 在读取前消费通知，读取期间的新通知保留给后续；已接纳读取自然
    /// 收束后，关闭优先抑制迟到结果（以及读取错误），不取消业务 Owner。
    pub async fn next(&self) -> Result<Option<SkillsFrame>> {
        self.gate
            .next_async(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A skills observation read is already in flight",
                    true,
                )
                .into(),
                |_| async {
                    Ok::<_, anyhow::Error>(StudioSkillsStateSnapshot::from(
                        self.skills.read(&self.workspace_id).await,
                    ))
                },
                |last, snapshot| {
                    let revision = snapshot.state.revision();
                    if *last == Some(revision) {
                        return PullStep::WaitAgain;
                    }
                    *last = Some(revision);
                    PullStep::Deliver(SkillsFrame {
                        owner_epoch: self.owner_epoch.clone(),
                        revision,
                        snapshot,
                    })
                },
            )
            .await
    }

    /// 只撤销本 reader 的准入和等待；不取消调用方父令牌或 runtime 读者令牌。
    pub fn request_close(&self) {
        self.gate.request_close();
    }

    /// Join 已接纳读取，再 drop 自己的 Signal 登记；可重复调用。
    ///
    /// 不关闭 Skills Owner、产品通知设施、执行器或其他线程。直接丢弃本对象
    /// 也会释放其 receiver 和共享 Owner 句柄；需要显式等待收束时使用 close。
    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}
