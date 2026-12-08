//! SettingsConfig 的权威只读观察：配置 revision → 同一提交边界内的脱敏查询。
//!
//! 复用配置 Owner 的 watch，不创建配置副本、Bus family 或转发任务。资源无业务 key
//! （key = `()`）；本模块只提供 Rust Owner facade，不声明生成器导出或跨层接线。

use anyhow::Result;
use pl_lifecycle::CancellationToken;
use pl_observation::{ObservationGate, PullStep};
use tokio::sync::watch;

use super::acp_accounts::AcpAccountRuntime;
use super::settings_api::read_settings_config_state;
use super::typed_observation::EitherSignal;
use crate::config::ConfigRuntime;
use crate::{ObservedResource, SettingsConfigSnapshot, StudioError, StudioErrorCode, StudioResult};

/// 单一 SettingsConfig 资源的一帧；不包含原始配置或凭据。
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsConfigFrame {
    /// 创建该观察的真实 runtime epoch。
    pub owner_epoch: String,
    /// 配置 Owner 的 revision，与 `state.revision()` 及值中的 revision 相同。
    pub revision: u64,
    pub state: ObservedResource<SettingsConfigSnapshot>,
}

/// 单在途的 SettingsConfig reader，持有既有 Owner 的共享句柄。
pub struct SettingsConfigObservation {
    config: ConfigRuntime,
    acp: AcpAccountRuntime,
    owner_epoch: String,
    gate: ObservationGate<EitherSignal<watch::Receiver<u64>, watch::Receiver<()>>, Option<u64>>,
}

impl SettingsConfigObservation {
    pub(crate) fn open(
        config: ConfigRuntime,
        acp: AcpAccountRuntime,
        owner_epoch: String,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> Self {
        // 先登记，首次 next 才 mark_current 并读取 Owner。
        let signal = EitherSignal(config.subscribe_settings(), acp.subscribe_state());
        Self {
            config,
            acp,
            owner_epoch,
            gate: ObservationGate::open(signal, None, cancellation.child_token())
                .with_runtime_cancellation(runtime_cancellation),
        }
    }

    /// 首次交付基线，之后等待配置提交；重复 revision 不交付。
    ///
    /// `Ok(None)` 表示关闭或取消。并发调用返回可 downcast 的 `StudioError::Busy`；
    /// 查询错误保留既有配置查询的原始错误链，且下次 next 可直接重读。
    /// 读取期间的新提交保留为未读；关闭抑制迟到的成功交付。
    pub async fn next(&self) -> Result<Option<SettingsConfigFrame>> {
        self.gate
            .next(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A settings config observation read is already in flight",
                    true,
                )
                .into(),
                |last| {
                    // command 锁同时保护 canonical 配置与 ACP 已观察水位；
                    // 复用现有脱敏投影，不泄露 ConfigRuntimeSnapshot。
                    let frame = self.config.with_consistent_snapshot(|settings, _| {
                        if *last == Some(settings.revision) {
                            return Ok(None);
                        }
                        let snapshot = read_settings_config_state(&self.acp, settings)?;
                        Ok::<_, anyhow::Error>(Some(SettingsConfigFrame {
                            owner_epoch: self.owner_epoch.clone(),
                            revision: settings.revision,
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

    /// 只撤销本 reader 的准入并唤醒等待者，不关闭配置或 ACP Owner。
    pub fn request_close(&self) {
        self.gate.request_close();
    }

    /// Join 已接纳读取并释放自己的 watch receiver；可重复调用。
    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}
