//! Updater 的只读 latest 观察：复用真实 Owner 的状态锁与 revision watch。
//!
//! key 为 `()`，表示该 runtime 的单一更新 Owner。观察不检查更新、不下载、
//! 不选择或回收安装器，也不声明 export ID 或 FRB/SDK 绑定。

use pl_lifecycle::CancellationToken;
use pl_observation::{ObservationGate, PullStep};
use tokio::sync::watch;

use super::updater::StudioUpdateRuntime;
use crate::{StudioError, StudioErrorCode, StudioResult, StudioUpdateStateSnapshot};

/// 完整 Updater 状态帧，保留活动、已验证更新和安装失败回执。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdaterFrame {
    pub owner_epoch: String,
    /// 与本帧 `state.revision()` 一致的 Owner revision。
    pub revision: u64,
    pub state: StudioUpdateStateSnapshot,
}

/// 单在途 Updater reader；不持有业务任务取消权。
pub struct UpdaterObservation {
    owner: StudioUpdateRuntime,
    owner_epoch: String,
    gate: ObservationGate<watch::Receiver<u64>, Option<u64>>,
}

impl UpdaterObservation {
    pub(crate) fn open(
        owner: StudioUpdateRuntime,
        owner_epoch: String,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> Self {
        let signal = owner.subscribe();
        Self {
            owner,
            owner_epoch,
            gate: ObservationGate::open(signal, None, cancellation.child_token())
                .with_runtime_cancellation(runtime_cancellation),
        }
    }

    /// 首次读取基线，之后按 Owner revision 交付 latest。
    ///
    /// `Ok(None)` 表示观察关闭或取消；并发调用返回 Busy。Owner 的领域失败
    /// 原样作为状态交付，不是传输关闭。读取前由 gate 消费当前唤醒，
    /// await 期间的新变化保留为未读；关闭先撤销准入，再 join 已接纳读取。
    pub async fn next(&self) -> StudioResult<Option<UpdaterFrame>> {
        self.gate
            .next_async(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "An updater observation read is already in flight",
                    true,
                ),
                |_| async { Ok::<_, StudioError>(self.owner.read().await) },
                |last, state| {
                    let revision = state.revision();
                    if *last == Some(revision) {
                        return PullStep::WaitAgain;
                    }
                    *last = Some(revision);
                    PullStep::Deliver(UpdaterFrame {
                        owner_epoch: self.owner_epoch.clone(),
                        revision,
                        state,
                    })
                },
            )
            .await
    }

    /// 只封闭本 reader；不取消检查、下载或安装交接。
    pub fn request_close(&self) {
        self.gate.request_close();
    }

    /// Join 已接纳读取并 drop 自己的 receiver；可重复调用。
    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}
