//! 配置快照到运行期观察的适配。
//!
//! 配置域只暴露有界快照与 revision/watch 通道；观察生命周期（epoch、取消、错误映射）
//! 与 ACP 账号身份属于产品运行期，适配留在 Runtime，不进入配置域。

use pl_lifecycle::CancellationToken;

use crate::config::ConfigRuntime;
use crate::studio::runtime::AcpAccountRuntime;
use crate::studio::runtime::latest_observation::{EitherSignal, LatestObservation, validate_scope};
use crate::studio::runtime::settings_api::{
    model_catalog_snapshot, model_catalog_state, read_settings_config_state,
};

/// Settings 与 ACP 身份在同一命令切面内读取。
pub(crate) fn observe_settings_config(
    config: &ConfigRuntime,
    acp: AcpAccountRuntime,
    owner_epoch: &str,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> LatestObservation<crate::StudioSettingsConfigStateSnapshot> {
    let signal = EitherSignal(config.subscribe_settings(), acp.subscribe_state());
    let owner = config.clone();
    LatestObservation::open(
        signal,
        owner_epoch,
        cancellation,
        runtime_cancellation,
        move |last| {
            std::future::ready(
                owner
                    .with_consistent_snapshot(|settings, _| {
                        if last == Some(settings.revision) {
                            return Ok(None);
                        }
                        read_settings_config_state(&acp, settings, owner.agents()).map(Some)
                    })
                    .map_err(anyhow::Error::from)
                    .and_then(|value| value)
                    .map_err(crate::studio_error_from_anyhow),
            )
        },
        |value| value.state.revision(),
    )
}

/// 模型目录与有效账号必须来自同一命令切面。
pub(crate) fn observe_model_catalog(
    config: &ConfigRuntime,
    owner_epoch: &str,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> LatestObservation<crate::StudioModelCatalogStateSnapshot> {
    let signal = config.subscribe_model_catalogs();
    let owner = config.clone();
    LatestObservation::open(
        signal,
        owner_epoch,
        cancellation,
        runtime_cancellation,
        move |last| {
            std::future::ready(
                owner
                    .with_consistent_snapshot(|settings, catalog| {
                        if last == Some(catalog.revision) {
                            return Ok(None);
                        }
                        Ok(Some(model_catalog_state(model_catalog_snapshot(
                            settings, catalog,
                        )?)))
                    })
                    .map_err(anyhow::Error::from)
                    .and_then(|value| value)
                    .map_err(crate::studio_error_from_anyhow),
            )
        },
        |value| value.state.revision(),
    )
}

/// Agent Profiles 目录的已发布视图。
pub(crate) fn observe_agent_profiles(
    config: &ConfigRuntime,
    owner_epoch: &str,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> LatestObservation<crate::StudioAgentProfilesStateSnapshot> {
    let signal = config.subscribe_agent_profiles();
    let owner = config.clone();
    LatestObservation::open(
        signal,
        owner_epoch,
        cancellation,
        runtime_cancellation,
        move |_| {
            std::future::ready(
                owner
                    .agent_profiles_snapshot()
                    .map(|value| Some(crate::StudioAgentProfilesStateSnapshot::from(value)))
                    .map_err(|error| crate::studio_error_from_anyhow(error.into())),
            )
        },
        |value| value.state.revision(),
    )
}

/// 指定环境作用域的 MCP 配置目录；初始化不建立任何 MCP 连接。
pub(crate) fn observe_mcp_catalog(
    config: &ConfigRuntime,
    scope: crate::McpScope,
    owner_epoch: &str,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> crate::StudioResult<LatestObservation<crate::McpCatalogSnapshot>> {
    if let crate::McpScope::Ssh { ssh_alias } = &scope {
        validate_scope(ssh_alias, "ssh_alias")?;
    }
    let signal = config
        .watch_mcp_catalog(&scope)
        .map_err(|error| crate::studio_error_from_anyhow(error.into()))?;
    let owner = config.clone();
    Ok(LatestObservation::open(
        signal,
        owner_epoch,
        cancellation,
        runtime_cancellation,
        move |_| {
            std::future::ready(
                owner
                    .mcp_catalog_snapshot(&scope)
                    .map(Some)
                    .map_err(|error| crate::studio_error_from_anyhow(error.into())),
            )
        },
        |value| value.revision,
    ))
}

/// Thread Mode 目录的已发布视图。
pub(crate) fn observe_thread_mode_catalog(
    config: &ConfigRuntime,
    owner_epoch: &str,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> LatestObservation<crate::mode::ThreadModeCatalogSnapshot> {
    let signal = config.subscribe_thread_modes();
    let owner = config.clone();
    LatestObservation::open(
        signal,
        owner_epoch,
        cancellation,
        runtime_cancellation,
        move |_| std::future::ready(Ok(Some(owner.read_thread_mode_catalog()))),
        |value| value.revision,
    )
}
