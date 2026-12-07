//! AgentProfiles 的权威只读观察：复用 Profile 资源自身的 revision/watch 与公开转换。
//!
//! 资源 key 为 `()`，表示整个 runtime 已发布的完整配置与逐文件诊断，不是运行期
//! Agent directory。查询不扫描文件、不读取技能目录、不触发 reload 或派发；
//! 外部文件编辑仍由既有 Owner 命令采用。本模块不声明 export ID 或跨层绑定。

use anyhow::Result;
use pl_lifecycle::CancellationToken;
use pl_observation::{ObservationGate, PullStep};
use tokio::sync::watch;

use crate::config::ConfigRuntime;
use crate::{
    ObservedResource, StudioAgentProfilesData, StudioAgentProfilesStateSnapshot, StudioError,
    StudioErrorCode, StudioResult,
};

/// 整个 runtime 已发布的 Agent Profiles 帧，沿用原公开载荷与字段边界。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfilesFrame {
    /// 创建该观察的真实 runtime epoch。
    pub owner_epoch: String,
    /// Profile 资源自身的 revision，与 `state.revision()` 一致，不是 Settings revision。
    pub revision: u64,
    pub state: ObservedResource<StudioAgentProfilesData>,
}

/// 持有既有配置 Owner 共享句柄的单在途 Profile reader。
pub struct AgentProfilesObservation {
    config: ConfigRuntime,
    owner_epoch: String,
    gate: ObservationGate<watch::Receiver<u64>, Option<u64>>,
}

impl AgentProfilesObservation {
    pub(crate) fn open(
        config: ConfigRuntime,
        owner_epoch: String,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> Self {
        // 先登记，首次 next 才 mark_current 并读取已发布的资源快照。
        let signal = config.subscribe_agent_profiles();
        Self {
            config,
            owner_epoch,
            gate: ObservationGate::open(signal, None, cancellation.child_token())
                .with_runtime_cancellation(runtime_cancellation),
        }
    }

    /// 首次交付基线，之后按 Profile revision 交付 latest，重复 revision 不交付。
    ///
    /// `Ok(None)` 表示关闭或取消；并发调用返回可 downcast 的 `StudioError::Busy`。
    /// 读取错误保留原始错误链且允许下次直接重读；文件诊断是公开载荷的一部分，
    /// 不转成传输错误。关闭后的值与错误由共享 gate 一致抑制。
    pub async fn next(&self) -> Result<Option<AgentProfilesFrame>> {
        self.gate
            .next(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "An agent profiles observation read is already in flight",
                    true,
                )
                .into(),
                |last| {
                    // Profile 资源锁内一次克隆内容、诊断、revision 与 updated_at；
                    // 原有公开转换只消费这份快照，不拼接更新的配置或文件。
                    let snapshot: StudioAgentProfilesStateSnapshot =
                        self.config.agent_profiles_snapshot()?.into();
                    let revision = snapshot.state.revision();
                    if *last == Some(revision) {
                        return Ok(PullStep::WaitAgain);
                    }
                    *last = Some(revision);
                    Ok(PullStep::Deliver(AgentProfilesFrame {
                        owner_epoch: self.owner_epoch.clone(),
                        revision,
                        state: snapshot.state,
                    }))
                },
            )
            .await
    }

    /// 只撤销本 reader 的准入，不取消 Profile 资源或配置 Owner。
    pub fn request_close(&self) {
        self.gate.request_close();
    }

    /// Join 已接纳读取并释放自身 watch receiver；可重复调用。
    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}
