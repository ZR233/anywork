//! ModelCatalog 的只读观察：复用配置 Owner 中独立的目录时钟与现有公开投影。
//!
//! 目录刷新不必推进 Settings revision；本 reader 只订阅既有 catalog watch，
//! 不启动探测、不建立目录副本，也不声明 export ID 或跨层绑定。资源 key 为 `()`。

use anyhow::Result;
use pl_lifecycle::CancellationToken;
use pl_observation::{ObservationGate, PullStep};
use tokio::sync::watch;

use super::settings_api::{model_catalog_snapshot, model_catalog_state};
use crate::config::ConfigRuntime;
use crate::{ModelCatalogSnapshot, ObservedResource, StudioError, StudioErrorCode, StudioResult};

/// 整个 runtime 的模型目录帧，保持既有公开目录载荷与机密字段边界。
#[derive(Debug, Clone, PartialEq)]
pub struct ModelCatalogFrame {
    /// 创建该观察的真实 runtime epoch。
    pub owner_epoch: String,
    /// Owner 的目录 revision，不是 Settings revision。
    /// 与 `state.revision()` 及值中的 revision 一致。
    pub revision: u64,
    pub state: ObservedResource<ModelCatalogSnapshot>,
}

/// 持有既有配置 Owner 共享句柄的单在途目录 reader。
pub struct ModelCatalogObservation {
    config: ConfigRuntime,
    owner_epoch: String,
    gate: ObservationGate<watch::Receiver<u64>, Option<u64>>,
}

impl ModelCatalogObservation {
    pub(crate) fn open(
        config: ConfigRuntime,
        owner_epoch: String,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> Self {
        // 先登记，首次 next 才 mark_current 并读取权威 Owner。
        let signal = config.subscribe_model_catalogs();
        Self {
            config,
            owner_epoch,
            gate: ObservationGate::open(signal, None, cancellation.child_token())
                .with_runtime_cancellation(runtime_cancellation),
        }
    }

    /// 首次交付基线，之后按目录 revision 交付 latest；相同 revision 不重复交付。
    ///
    /// `Ok(None)` 表示关闭或取消；并发调用返回可 downcast 的 `StudioError::Busy`。
    /// 查询错误保留原始错误链且允许下次直接重读。标记唤醒发生在读取前，
    /// 读取期间的目录变化仍保留为未读；关闭后的值和错误由共享 gate 一致抑制。
    pub async fn next(&self) -> Result<Option<ModelCatalogFrame>> {
        self.gate
            .next(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A model catalog observation read is already in flight",
                    true,
                )
                .into(),
                |last| {
                    // 目录状态和 effective accounts 必须来自同一提交切面：
                    // 探测完成也在此 command 边界内发布两者及 catalog revision。
                    let frame = self.config.with_consistent_snapshot(|settings, catalog| {
                        if *last == Some(catalog.revision) {
                            return Ok(None);
                        }
                        let snapshot =
                            model_catalog_state(model_catalog_snapshot(settings, catalog)?);
                        Ok::<_, anyhow::Error>(Some(ModelCatalogFrame {
                            owner_epoch: self.owner_epoch.clone(),
                            revision: catalog.revision,
                            state: snapshot.state,
                        }))
                    })??;
                    let Some(frame) = frame else {
                        return Ok(PullStep::WaitAgain);
                    };
                    *last = Some(frame.revision);
                    Ok(PullStep::Deliver(frame))
                },
            )
            .await
    }

    /// 只撤销本 reader 的准入，不停止目录探测或配置 Owner。
    pub fn request_close(&self) {
        self.gate.request_close();
    }

    /// Join 已接纳读取并释放自身 watch receiver；可重复调用。
    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}
