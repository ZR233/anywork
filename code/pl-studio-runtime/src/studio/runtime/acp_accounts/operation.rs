//! 一次认证/额度操作租用账户连接，独占操作身份与探测 session。
//! 进程、SDK 汇合及物理回收只属于账户连接 owner。

use std::sync::Arc;

use crate::{AcpAuthAction, AcpAuthFailureCode, AcpAuthStage, AcpAuthState};
use tokio::sync::watch;

use super::super::acp_worker::PROCESS_CLEANUP_LIMIT;
use super::mapping::{AcpFailure, map_auth_error, map_auth_server, map_progress};
use super::registry::{AcpAccountInner, Operation};
use super::strategy::AcpAgentStrategy;

/// 一次操作的启动意图；全部字段来自受理时的 canonical 配置快照与请求本身。
pub(super) struct OperationPlan {
    /// 受理时冻结的用户定义；模板与通用 command 共用后续监督及认证通路。
    pub definition: crate::config::AcpServiceDefinition,
    pub action: AcpAuthAction,
    pub read_configuration: bool,
    pub commands: pl_acp::auth::mpsc::Receiver<pl_acp::auth::AuthCommand>,
}

/// 操作只租用账户连接；结束不取消或回收共享进程。
pub(super) async fn run(
    inner: Arc<AcpAccountInner>,
    operation: Arc<Operation>,
    plan: OperationPlan,
) {
    if operation.cancel.is_cancelled() {
        inner.complete_operation(
            &operation.account_id,
            operation.generation,
            operation.connection_revision,
            AcpAuthState::Cancelled,
            None,
            None,
        );
        return;
    }
    let runtime = super::admission::AcpAccountRuntime {
        inner: inner.clone(),
    };
    let paths = inner.store.paths().clone();
    let definition = plan.definition.clone();
    let cache_stamp = tokio::task::spawn_blocking(move || {
        super::config_cache::launch_stamp(&paths, &definition).ok()
    })
    .await
    .ok()
    .flatten();
    let connection = runtime.connection(&plan.definition);
    let prepared = match connection.as_ref() {
        Ok(connection) => tokio::select! {
            biased;
            () = operation.cancel.cancelled() => Err(AcpFailure { code: AcpAuthFailureCode::Cancelled, stage: AcpAuthStage::Config, retryable: false }),
            result = connection.prepared() => result,
        },
        Err(_) => Err(AcpFailure {
            code: AcpAuthFailureCode::ConfigChanged,
            stage: AcpAuthStage::Config,
            retryable: false,
        }),
    };
    let prepared = match prepared {
        Ok(value) => value,
        Err(failure) => {
            if let Ok(connection) = connection.as_ref()
                && connection.is_closing()
            {
                inner.publish_closing(
                    &operation.account_id,
                    operation.generation,
                    operation.connection_revision,
                    Some(failure.failure()),
                );
                let _ = connection.wait().await;
            }
            inner.complete_operation(
                &operation.account_id,
                operation.generation,
                operation.connection_revision,
                if operation.cancel.is_cancelled() {
                    AcpAuthState::Cancelled
                } else {
                    failure.into_state()
                },
                None,
                None,
            );
            return;
        }
    };
    let capabilities = prepared
        .protocol
        .initialized()
        .await
        .ok()
        .map(|value| value.agent_capabilities.clone());
    if capabilities
        .as_ref()
        .is_some_and(|value| value.session_capabilities.close.is_none())
    {
        tracing::warn!(account_id = %operation.account_id,
            "ACP server does not support independent probe session close; remote resources remain until account shutdown");
    }
    let strategy = AcpAgentStrategy::for_definition(&plan.definition);
    let (progress, mut receiver) = watch::channel(pl_acp::auth::AuthProgress::Initializing);
    let installation_id = prepared.installation_id;
    let usage_command = prepared.usage_command;
    let request = pl_acp::auth::AuthRequest {
        probe_cwd: dunce::simplified(&prepared.probe_dir)
            .to_string_lossy()
            .into_owned(),
        action: if plan.read_configuration {
            pl_acp::auth::AuthAction::ReadConfiguration {
                open_timeout: std::time::Duration::from_secs(30),
            }
        } else {
            strategy
                .action(&plan.action)
                .expect("admitted ACP strategy action")
        },
        commands: plan.commands,
        cleanup: pl_acp::auth::CleanupBudget::new(PROCESS_CLEANUP_LIMIT),
        cancellation: operation.cancel.clone(),
        progress,
        expected_server_version: prepared.expected_version,
    };
    let mut flow = Box::pin(pl_acp::auth::run(prepared.protocol, request));
    let mut progress_open = true;
    let mut configuration_invalidated = false;
    let protocol = loop {
        tokio::select! {
            biased;
            changed = receiver.changed(), if progress_open => {
                if changed.is_err() { progress_open = false; continue; }
                let state = map_progress(&receiver.borrow_and_update(), &operation.operation_id, &plan.action);
                if let Some(state) = state {
                    if !configuration_invalidated
                        && matches!(state, AcpAuthState::Required { .. } | AcpAuthState::Authenticating { .. })
                    {
                        let account = operation.clone();
                        let owner = inner.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            owner.config.with_acp_snapshot(|_, config| {
                                if !account.cancel.is_cancelled()
                                    && config.definitions.contains_key(&account.account_id)
                                {
                                    let _ = super::config_cache::invalidate(owner.store.paths(), &account.account_id);
                                }
                            })
                        }).await;
                        configuration_invalidated = true;
                    }
                    match state {
                        AcpAuthState::Closing { .. } => inner.publish_closing(&operation.account_id, operation.generation, operation.connection_revision, None),
                        state => inner.publish_progress(&operation.account_id, operation.generation, operation.connection_revision, state),
                    }
                }
            }
            result = &mut flow => break result,
        }
    };
    drop(flow);
    if let Ok(connection) = connection.as_ref()
        && connection.is_closing()
    {
        inner.publish_closing(
            &operation.account_id,
            operation.generation,
            operation.connection_revision,
            None,
        );
        let _ = connection.wait().await;
    }
    let probe_id = match &protocol {
        Ok(pl_acp::auth::AuthOutcome::Verified {
            initial_configuration,
            ..
        }) => Some(initial_configuration.session_id.to_string()),
        Err(error) => error.probe_session_id().map(ToString::to_string),
    };
    let (mut state, mut usage, mut configuration) =
        terminal_result(protocol, &operation, &plan.action, strategy, capabilities);
    if matches!(plan.action, AcpAuthAction::QueryUsage)
        && matches!(strategy, AcpAgentStrategy::AgyCli)
        && connection
            .as_ref()
            .is_ok_and(|connection| !connection.is_closing())
        && let AcpAuthState::Verified { server, .. } = &state
    {
        let quota_state = if let Some(command) = usage_command {
            let version = server
                .as_ref()
                .and_then(|server| semver::Version::parse(&server.version).ok());
            if version.is_some_and(|version| version < semver::Version::new(1, 5, 22)) {
                crate::AcpUsageState::Unavailable
            } else {
                super::strategy::agy_cli::query(
                    (*command).clone(),
                    &inner.workers,
                    &operation.cancel,
                )
                .await
            }
        } else {
            crate::AcpUsageState::Unavailable
        };
        usage = Some(crate::AcpUsageObservation {
            checked_at: crate::studio::unix_seconds(),
            state: quota_state,
        });
    }
    if connection
        .as_ref()
        .is_ok_and(|connection| connection.is_closing())
        && matches!(state, AcpAuthState::Verified { .. })
    {
        state = AcpFailure {
            code: AcpAuthFailureCode::Transport,
            stage: AcpAuthStage::Initialize,
            retryable: true,
        }
        .into_state();
        usage = None;
        configuration = None;
    }
    let configuration =
        configuration.map(|snapshot| super::config_cache::ConfigurationObservation {
            observation_id: uuid::Uuid::new_v4(),
            snapshot,
        });
    if let Some(probe_id) = probe_id {
        let definition = plan.definition.clone();
        let snapshot = configuration.clone();
        let owner = inner.clone();
        let account = operation.clone();
        let saved = tokio::task::spawn_blocking(move || {
            owner.config.with_acp_snapshot(|_, config| {
                if !config.definitions.contains_key(&definition.id) {
                    return Ok(());
                }
                super::config_cache::record(
                    owner.store.paths(),
                    &definition,
                    cache_stamp,
                    installation_id,
                    probe_id,
                    snapshot.filter(|_| !account.cancel.is_cancelled()),
                )
            })?
        })
        .await;
        if !matches!(saved, Ok(Ok(()))) {
            tracing::warn!(account_id = %operation.account_id, "ACP config cache write failed");
        }
    }
    inner.complete_operation(
        &operation.account_id,
        operation.generation,
        operation.connection_revision,
        state,
        usage,
        configuration,
    );
}

/// 协议结果到终态；取消优先于其它失败类别，其余按类型化失败呈现。
///
/// 版本闸门由协议客户端在 `initialize` 之后、任何探测会话与登录请求之前执行（它持有
/// `expected_server_version`）：版本不符时这里只会收到类型化失败，因此不再有第二套迟到比较
/// （design/28 §28.3）。
fn terminal_result(
    protocol: Result<pl_acp::auth::AuthOutcome, pl_acp::auth::AuthError>,
    operation: &Operation,
    action: &AcpAuthAction,
    strategy: AcpAgentStrategy,
    capabilities: Option<crate::acp_schema::AgentCapabilities>,
) -> (
    AcpAuthState,
    Option<crate::AcpUsageObservation>,
    Option<crate::AcpConfigSnapshot>,
) {
    match protocol {
        Ok(pl_acp::auth::AuthOutcome::Verified {
            server,
            report,
            initial_configuration,
        }) => {
            let checked_at = crate::studio::unix_seconds();
            let configuration =
                matches!(action, AcpAuthAction::Check).then(|| crate::AcpConfigSnapshot {
                    account_id: operation.account_id.clone(),
                    connection_revision: operation.connection_revision,
                    server_version: server.as_ref().map(|server| server.version.clone()),
                    fetched_at: checked_at,
                    capabilities,
                    config_options: initial_configuration.config_options,
                    modes: initial_configuration.modes,
                });
            let state = AcpAuthState::Verified {
                checked_at,
                server: map_auth_server(server),
            };
            let usage_update = (matches!(action, AcpAuthAction::QueryUsage)
                && matches!(strategy, AcpAgentStrategy::Antigravity))
            .then(|| crate::AcpUsageObservation {
                checked_at,
                state: report.and_then(|report| strategy.report(report)).unwrap_or(
                    crate::AcpUsageState::Failed {
                        code: crate::AcpUsageFailureCode::InvalidResponse,
                    },
                ),
            });
            (state, usage_update, configuration)
        }
        Err(error) => {
            let state = if operation.cancel.is_cancelled()
                && matches!(error.kind(), pl_acp::auth::AuthFailureKind::Cancelled)
            {
                AcpAuthState::Cancelled
            } else {
                map_auth_error(&error).into_state()
            };
            (state, None, None)
        }
    }
}
