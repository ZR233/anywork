//! 按真实 McpScope 登记的 MCP 配置目录观察，不是 Thread MCP 连接状态。
//!
//! 复用配置 Owner 的 scoped cache/revision/watch。首次打开未加载的 scope 会沿用
//! 原 watch API 的扫描初始化；之后 next 只读该已登记 scope 的缓存。
//! 不订阅执行权限通道、不激活连接，也不声明 export ID 或跨层绑定。

use anyhow::Result;
use pl_lifecycle::CancellationToken;
use pl_observation::{ObservationGate, PullStep};
use tokio::sync::watch;

use crate::config::ConfigRuntime;
use crate::{McpCatalogSnapshot, McpScope, StudioError, StudioErrorCode, StudioResult};

/// 一个作用域目录的完整公开快照及真实印章。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCatalogFrame {
    pub owner_epoch: String,
    /// 与 `state.revision` 一致；资源 key 是 `state.scope`。
    pub revision: u64,
    pub state: McpCatalogSnapshot,
}

/// 绑定已登记作用域的单在途 reader；关闭不撤销配置执行权限或关闭业务 Owner。
pub struct McpCatalogObservation {
    config: ConfigRuntime,
    scope: McpScope,
    owner_epoch: String,
    gate: ObservationGate<watch::Receiver<u64>, Option<u64>>,
}

impl McpCatalogObservation {
    pub(crate) fn open(
        config: ConfigRuntime,
        scope: McpScope,
        owner_epoch: String,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> Result<Self> {
        if let McpScope::Ssh { ssh_alias } = &scope {
            super::typed_observation::validate_scope(ssh_alias, "ssh_alias")?;
        }
        // 先在同一个 Owner 中初始化并登记 scope；失败不会交付一个伪造空 reader。
        let signal = config.watch_mcp_catalog(&scope)?;
        Ok(Self {
            config,
            scope,
            owner_epoch,
            gate: ObservationGate::open(signal, None, cancellation.child_token())
                .with_runtime_cancellation(runtime_cancellation),
        })
    }

    /// 成功登记的实际资源 key，不从目录项 ID、展示名或 SSH 连接推断。
    pub fn scope(&self) -> &McpScope {
        &self.scope
    }

    /// 首帧读取基线，之后按 scope 的目录 revision 交付 latest。
    ///
    /// 目录空值、删除后的目录及坏文件诊断原样交付；查询错误保留原始错误链，
    /// 允许下次直接重读，不改成 Closed 或空值。并发调用返回可 downcast 的
    /// StudioError::Busy；`Ok(None)` 只表示观察终止或取消。
    pub async fn next(&self) -> Result<Option<McpCatalogFrame>> {
        self.gate
            .next(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "An MCP catalog observation read is already in flight",
                    true,
                )
                .into(),
                |last| {
                    // 同一 scope 锁下取得 scope、entries、diagnostics 和 revision。
                    // stamp 不取 watch 值，也不取 Settings 或执行权限版本。
                    let state = self.config.mcp_catalog_snapshot(&self.scope)?;
                    if *last == Some(state.revision) {
                        return Ok(PullStep::WaitAgain);
                    }
                    *last = Some(state.revision);
                    Ok(PullStep::Deliver(McpCatalogFrame {
                        owner_epoch: self.owner_epoch.clone(),
                        revision: state.revision,
                        state,
                    }))
                },
            )
            .await
    }

    /// 只封闭本 reader 并唤醒等待者，不撤销 scope 的执行权限。
    pub fn request_close(&self) {
        self.gate.request_close();
    }

    /// Join 已接纳读取并 drop 自身 receiver；不清除 scope 缓存或业务连接。
    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigPaths, ConfigStore};

    #[tokio::test]
    async fn closing_one_directory_reader_preserves_authority_and_other_readers() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let config =
            ConfigRuntime::initialize(ConfigStore::new(ConfigPaths::from_config_dir(temp.path())))?;
        let scope = McpScope::Ssh {
            ssh_alias: "b".into(),
        };
        let caller = CancellationToken::new();
        let runtime = CancellationToken::new();
        let reader = McpCatalogObservation::open(
            config.clone(),
            scope.clone(),
            "runtime-epoch".into(),
            caller.clone(),
            runtime.clone(),
        )?;
        let other = McpCatalogObservation::open(
            config.clone(),
            scope.clone(),
            "runtime-epoch".into(),
            CancellationToken::new(),
            runtime.clone(),
        )?;
        let baseline = reader.next().await?.expect("baseline");
        let execution =
            config.resolve_thread_mcp_snapshot(&scope, temp.path(), temp.path(), None)?;
        let authority_updates = config
            .subscribe_mcp_authority(&scope)
            .expect("loaded scope");
        assert!(execution.authorization.is_active());
        reader.request_close();
        reader.close().await?;
        assert!(reader.next().await?.is_none());
        assert!(execution.authorization.is_active());
        assert!(!authority_updates.has_changed()?);
        assert!(!caller.is_cancelled() && !runtime.is_cancelled());
        assert_eq!(other.next().await?, Some(baseline));
        other.close().await?;
        assert!(execution.authorization.is_active());
        Ok(())
    }
}
