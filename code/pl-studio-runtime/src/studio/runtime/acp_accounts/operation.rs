//! 一次认证/额度操作租用账户连接，独占操作身份与探测 session。
//! 进程、SDK 汇合及物理回收只属于账户连接 owner。

use std::sync::{Arc, atomic::Ordering};

use crate::{AcpAuthAction, AcpAuthFailureCode, AcpAuthStage, AcpAuthState};
use tokio::sync::watch;

use super::super::acp_worker::PROCESS_CLEANUP_LIMIT;
use super::config_cache::ConfigurationObservation;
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
    pub restart_previous: Option<Arc<super::connection::AccountConnection>>,
}

/// 普通操作只租用连接；Restart 先回收已原子封口的旧实例，再复用同一认证流程。
pub(super) async fn run(
    inner: Arc<AcpAccountInner>,
    operation: Arc<Operation>,
    plan: OperationPlan,
) {
    if matches!(operation.action, AcpAuthAction::Restart)
        && let Err(terminal) =
            prepare_restart(&inner, &operation, plan.restart_previous.as_ref()).await
    {
        inner.complete_operation(
            &operation.account_id,
            operation.generation,
            operation.connection_revision,
            super::registry::OperationOutcome::terminal(terminal),
        );
        return;
    }
    if operation.cancel.is_cancelled() {
        inner.complete_operation(
            &operation.account_id,
            operation.generation,
            operation.connection_revision,
            super::registry::OperationOutcome::terminal(AcpAuthState::Cancelled),
        );
        return;
    }
    let runtime = super::admission::AcpAccountRuntime {
        inner: inner.clone(),
    };
    let paths = inner.paths.clone();
    let definition = plan.definition.clone();
    let cache_stamp = tokio::task::spawn_blocking(move || {
        super::config_cache::launch_stamp(&paths, &definition).ok()
    })
    .await
    .ok()
    .flatten();
    let connection = runtime.connection_for_operation(&plan.definition, &operation);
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
                super::registry::OperationOutcome::terminal(if operation.cancel.is_cancelled() {
                    AcpAuthState::Cancelled
                } else {
                    failure.into_state()
                }),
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
                    let revoke = matches!(state, AcpAuthState::Required { .. } | AcpAuthState::Authenticating { .. });
                    if revoke && operation.cancel_on_auth_required {
                        operation.auth_required_aborted.store(true, Ordering::Release);
                        operation.cancel.cancel();
                    } else {
                        match state {
                            AcpAuthState::Closing { .. } => inner.publish_closing(&operation.account_id, operation.generation, operation.connection_revision, None),
                            state => inner.publish_progress(&operation.account_id, operation.generation, operation.connection_revision, state),
                        }
                    }
                    if !configuration_invalidated && revoke {
                        let account = operation.clone();
                        let owner = inner.clone();
                        let invalidated = tokio::task::spawn_blocking(move || {
                            owner.config.with_acp_snapshot(|_, _| {
                                if current_operation(&owner, &account).is_some() {
                                    super::config_cache::invalidate(&owner.paths, &account.account_id)?;
                                }
                                Ok::<_, anyhow::Error>(())
                            })?
                        }).await;
                        if !matches!(invalidated, Ok(Ok(()))) {
                            tracing::warn!(account_id = %operation.account_id, "ACP config cache authentication invalidation failed");
                        }
                        configuration_invalidated = true;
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
    let (mut state, mut usage, mut configuration, mut quota_outcome) =
        terminal_result(protocol, &operation, &plan.action, strategy, capabilities);
    if matches!(plan.action, AcpAuthAction::QueryUsage)
        && matches!(strategy, AcpAgentStrategy::AgyCli)
        && connection
            .as_ref()
            .is_ok_and(|connection| !connection.is_closing())
        && let AcpAuthState::Verified { server, .. } = &state
    {
        let (quota_state, checked_at, outcome) = if let Some(command) = usage_command {
            let version = server
                .as_ref()
                .and_then(|server| semver::Version::parse(&server.version).ok());
            if version.is_some_and(|version| version < semver::Version::new(1, 5, 22)) {
                (
                    crate::AcpUsageState::Unavailable,
                    crate::studio::unix_seconds(),
                    super::quota::QuotaOutcome::PauseRecovery,
                )
            } else {
                let parsed = super::strategy::agy_cli::query(
                    (*command).clone(),
                    &inner.workers,
                    &operation.cancel,
                )
                .await;
                let checked_at = crate::studio::unix_seconds();
                let outcome = quota_outcome_from_parsed(&parsed, checked_at);
                (parsed.state, checked_at, outcome)
            }
        } else {
            (
                crate::AcpUsageState::Unavailable,
                crate::studio::unix_seconds(),
                super::quota::QuotaOutcome::PauseRecovery,
            )
        };
        usage = Some(crate::AcpUsageObservation {
            checked_at,
            state: quota_state,
        });
        quota_outcome = Some(outcome);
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
        quota_outcome = None;
    }
    let authentication_failed = matches!(&state, AcpAuthState::Failed { failure }
        if failure.code == AcpAuthFailureCode::Authentication);
    if probe_id.is_some() || (authentication_failed && !configuration_invalidated) {
        let definition = plan.definition.clone();
        let owner = inner.clone();
        let account = operation.clone();
        let terminal = state.clone();
        let usage_update = usage.clone();
        let saved = tokio::task::spawn_blocking(move || {
            owner.config.with_acp_snapshot(|_, _| {
                let current = current_operation(&owner, &account);
                let observation = configuration.filter(|_| {
                    current == Some(true)
                        && !account.cancel.is_cancelled()
                        && !account.cancel_requested.load(Ordering::Acquire)
                });
                if current.is_some() {
                    if authentication_failed && !configuration_invalidated
                        && let Err(error) = super::config_cache::invalidate(&owner.paths, &definition.id)
                    {
                        tracing::warn!(account_id = %definition.id, %error, "ACP config cache authentication invalidation failed");
                    }
                    if let Some(probe_id) = probe_id
                        && let Err(error) = super::config_cache::record(
                            &owner.paths, &definition, cache_stamp, installation_id,
                            probe_id, observation.clone(),
                        )
                    {
                        tracing::warn!(account_id = %definition.id, %error, "ACP config cache write failed");
                    }
                }
                // Publish in the same Settings transaction as the disk write:
                // a formal contradiction must see either the old or the new
                // observation consistently, never a split disk/memory update.
                owner.complete_operation(
                    &account.account_id,
                    account.generation,
                    account.connection_revision,
                    super::registry::OperationOutcome {
                        terminal,
                        usage_update,
                        configuration: observation,
                        quota_outcome,
                    },
                );
            })
        })
        .await;
        if matches!(saved, Ok(Ok(()))) {
            return;
        }
        tracing::warn!(account_id = %operation.account_id, "ACP config cache transaction failed");
    }
    inner.complete_operation(
        &operation.account_id,
        operation.generation,
        operation.connection_revision,
        super::registry::OperationOutcome {
            terminal: state,
            usage_update: usage,
            configuration: None,
            quota_outcome,
        },
    );
}

/// Waiting is bounded, but the original account supervisor and retirement registry retain
/// ownership after timeout/cancellation. Neither the background driver nor business acquisition
/// can create the successor before this handoff is committed under the operation owner lock.
async fn prepare_restart(
    inner: &AcpAccountInner,
    operation: &Operation,
    previous: Option<&Arc<super::connection::AccountConnection>>,
) -> Result<(), AcpAuthState> {
    let cleanup = match previous {
        Some(previous) => {
            previous
                .close_until(tokio::time::Instant::now() + PROCESS_CLEANUP_LIMIT)
                .await
        }
        None => Ok(()),
    };
    let failure = cleanup.err().map(|_| AcpFailure {
        code: AcpAuthFailureCode::Cleanup,
        stage: AcpAuthStage::Cleanup,
        retryable: true,
    });
    let mut registry = inner.lock();
    let closed = registry.closed;
    let Some(slot) = registry
        .slots
        .get_mut(&operation.account_id)
        .filter(|slot| {
            !slot.retired
                && slot.identity.enabled
                && slot.revision == operation.connection_revision
                && slot
                    .operation
                    .as_ref()
                    .is_some_and(|current| current.generation == operation.generation)
        })
    else {
        return Err(failure.map_or(AcpAuthState::Cancelled, AcpFailure::into_state));
    };
    let cancelled = closed
        || operation.cancel.is_cancelled()
        || operation.cancel_requested.load(Ordering::Acquire);
    slot.lifecycle.state = match failure.as_ref() {
        Some(failure) => crate::AcpConnectionState::Blocked {
            failure: failure.failure(),
        },
        None if cancelled => crate::AcpConnectionState::Stopped,
        None => crate::AcpConnectionState::Starting,
    };
    registry.bump();
    drop(registry);
    inner.notify();
    if let Some(failure) = failure {
        Err(failure.into_state())
    } else if cancelled {
        Err(AcpAuthState::Cancelled)
    } else {
        Ok(())
    }
}

/// `None` is a revoked operation; `Some(false)` can still record the physical
/// probe identity, but a formal contradiction has revoked its catalog write.
fn current_operation(inner: &AcpAccountInner, operation: &Operation) -> Option<bool> {
    let registry = inner.lock();
    let slot = registry.slots.get(&operation.account_id).filter(|slot| {
        !slot.retired
            && slot.revision == operation.connection_revision
            && slot
                .operation
                .as_ref()
                .is_some_and(|current| current.generation == operation.generation)
    })?;
    Some(!registry.closed && slot.discard_configuration_from != Some(operation.generation))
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
    Option<ConfigurationObservation>,
    Option<super::quota::QuotaOutcome>,
) {
    match protocol {
        Ok(pl_acp::auth::AuthOutcome::Verified {
            server,
            report,
            initial_configuration,
        }) => {
            let checked_at = crate::studio::unix_seconds();
            let configuration =
                matches!(action, AcpAuthAction::Check).then(|| ConfigurationObservation {
                    observation_id: uuid::Uuid::new_v4(),
                    probe_generation: Some(operation.generation),
                    snapshot: crate::AcpConfigSnapshot {
                        account_id: operation.account_id.clone(),
                        connection_revision: operation.connection_revision,
                        server_version: server.as_ref().map(|server| server.version.clone()),
                        fetched_at: checked_at,
                        capabilities,
                        config_options: initial_configuration.config_options,
                        modes: initial_configuration.modes,
                    },
                    legacy_available_models: Some(
                        if matches!(strategy, AcpAgentStrategy::AgyCli) {
                            initial_configuration.legacy_available_models
                        } else {
                            Vec::new()
                        },
                    ),
                });
            let state = AcpAuthState::Verified {
                checked_at,
                server: map_auth_server(server),
            };
            let (usage_update, quota_outcome) = if matches!(action, AcpAuthAction::QueryUsage)
                && matches!(strategy, AcpAgentStrategy::Antigravity)
            {
                match report.and_then(|report| strategy.report(report)) {
                    Some(parsed) => {
                        let outcome = quota_outcome_from_parsed(&parsed, checked_at);
                        (
                            Some(crate::AcpUsageObservation {
                                checked_at,
                                state: parsed.state,
                            }),
                            Some(outcome),
                        )
                    }
                    None => (
                        Some(crate::AcpUsageObservation {
                            checked_at,
                            state: crate::AcpUsageState::Failed {
                                code: crate::AcpUsageFailureCode::InvalidResponse,
                            },
                        }),
                        Some(super::quota::QuotaOutcome::TransientFailure),
                    ),
                }
            } else {
                (None, None)
            };
            (state, usage_update, configuration, quota_outcome)
        }
        Err(error) => {
            let mapped = map_auth_error(&error);
            if operation.auth_required_aborted.load(Ordering::Acquire) {
                let state = if matches!(mapped.stage, AcpAuthStage::Close | AcpAuthStage::Cleanup) {
                    mapped.into_state()
                } else {
                    AcpFailure {
                        code: AcpAuthFailureCode::Authentication,
                        stage: AcpAuthStage::Authenticate,
                        retryable: true,
                    }
                    .into_state()
                };
                (
                    state,
                    None,
                    None,
                    Some(super::quota::QuotaOutcome::AuthInvalidated),
                )
            } else if operation.cancel.is_cancelled()
                && matches!(error.kind(), pl_acp::auth::AuthFailureKind::Cancelled)
            {
                (AcpAuthState::Cancelled, None, None, None)
            } else {
                (mapped.into_state(), None, None, None)
            }
        }
    }
}

fn quota_outcome_from_parsed(
    parsed: &super::strategy::ParsedUsageReport,
    checked_at: i64,
) -> super::quota::QuotaOutcome {
    match &parsed.state {
        crate::AcpUsageState::Ready { .. } => super::quota::QuotaOutcome::Report(
            parsed
                .verdict_at(checked_at)
                .expect("Ready usage report always has a quota verdict"),
        ),
        crate::AcpUsageState::NotApplicable => super::quota::QuotaOutcome::PauseRecovery,
        crate::AcpUsageState::Unavailable | crate::AcpUsageState::Failed { .. } => {
            super::quota::QuotaOutcome::TransientFailure
        }
    }
}
