//! ACP 接入与认证的 Bridge 转换。
//!
//! 只做 wire ↔ FRB 镜像的字面映射：不解释状态、不重排 revision，也不在此处产生任何资源或
//! 副作用。凭据、进程与 SDK 类型都不进入这条边界。

use crate::api::studio::types::{
    BridgeAcpAccountCatalog, BridgeAcpAccountSettings, BridgeAcpAccountTemplate,
    BridgeAcpAccountUpdate, BridgeAcpAuthAccount, BridgeAcpAuthAction,
    BridgeAcpAuthActiveOperation, BridgeAcpAuthFailure, BridgeAcpAuthFailureCode,
    BridgeAcpAuthMethod, BridgeAcpAuthMethodKind, BridgeAcpAuthSnapshot, BridgeAcpAuthStage,
    BridgeAcpAuthState, BridgeAcpConnectionState, BridgeAcpProvider, BridgeAcpQuotaGroup,
    BridgeAcpQuotaLimit, BridgeAcpQuotaRemaining, BridgeAcpServerInfo, BridgeAcpUsageFailureCode,
    BridgeAcpUsageObservation, BridgeAcpUsageState,
};

pub(crate) fn bridge_acp_provider(provider: pl_studio_runtime::AcpProvider) -> BridgeAcpProvider {
    match provider {
        pl_studio_runtime::AcpProvider::Antigravity => BridgeAcpProvider::Antigravity,
    }
}

pub(crate) fn bridge_acp_account_settings(
    account: pl_studio_runtime::AcpAccountSettings,
) -> BridgeAcpAccountSettings {
    BridgeAcpAccountSettings {
        billing_policy: account.billing_policy.map(Into::into),
        account_id: account.account_id,
        name: account.name,
        template: account.template.map(bridge_acp_provider),
        enabled: account.enabled,
        command: account.command,
        args: account.args,
        env: account.env.into_iter().collect(),
        document_revision: account.document_revision,
        connection_revision: account.connection_revision,
    }
}

pub(crate) fn bridge_acp_account_catalog(
    catalog: pl_studio_runtime::AcpAccountCatalog,
) -> BridgeAcpAccountCatalog {
    BridgeAcpAccountCatalog {
        templates: catalog
            .templates
            .into_iter()
            .map(|template| BridgeAcpAccountTemplate {
                provider: bridge_acp_provider(template.provider),
                display_name: template.display_name,
                description: template.description,
                icon_key: template.icon_key,
                supported_version: template.supported_version,
                install_url: template.install_url,
                terms_url: template.terms_url,
                automatic_install: super::acp_install::bridge_acp_install_availability(
                    template.automatic_install,
                ),
            })
            .collect(),
    }
}

/// 保存意图 → wire 请求；`expected_revision` 是调用方观察到的 Settings revision。
pub(crate) fn update_acp_account_request(
    operation_id: String,
    expected_document_revision: Option<u64>,
    account: BridgeAcpAccountUpdate,
) -> Result<pl_studio_runtime::UpdateAcpAccountRequest, crate::api::studio::types::BridgeError> {
    use crate::api::studio::types::billing::BridgeAcpBillingPolicyUpdate;

    let billing_policy = match account.billing_policy {
        None => None,
        Some(BridgeAcpBillingPolicyUpdate::Clear) => Some(super::billing::policy_intent(None)?),
        Some(BridgeAcpBillingPolicyUpdate::Set { policy }) => {
            Some(super::billing::policy_intent(Some(policy))?)
        }
    };
    Ok(pl_studio_runtime::UpdateAcpAccountRequest {
        operation_id,
        expected_document_revision,
        account: pl_studio_runtime::AcpAccountUpdate {
            account_id: account.account_id,
            name: account.name,
            template: account.template.map(protocol_provider),
            command: account.command,
            args: account.args,
            env: account.env.into_iter().collect(),
            enabled: account.enabled,
            billing_policy,
        },
    })
}

fn protocol_provider(provider: BridgeAcpProvider) -> pl_studio_runtime::AcpProvider {
    match provider {
        BridgeAcpProvider::Antigravity => pl_studio_runtime::AcpProvider::Antigravity,
    }
}

/// 认证动作 → wire 请求体。
pub(crate) fn protocol_auth_action(
    action: BridgeAcpAuthAction,
) -> pl_studio_runtime::AcpAuthAction {
    match action {
        BridgeAcpAuthAction::Check => pl_studio_runtime::AcpAuthAction::Check,
        BridgeAcpAuthAction::QueryUsage => pl_studio_runtime::AcpAuthAction::QueryUsage,
        BridgeAcpAuthAction::Restart => pl_studio_runtime::AcpAuthAction::Restart,
    }
}

pub(crate) fn bridge_acp_auth_snapshot(
    snapshot: pl_studio_runtime::AcpAuthSnapshot,
) -> BridgeAcpAuthSnapshot {
    BridgeAcpAuthSnapshot {
        revision: snapshot.revision,
        updated_at: snapshot.updated_at,
        accounts: snapshot
            .accounts
            .into_iter()
            .map(|account| BridgeAcpAuthAccount {
                account_id: account.account_id,
                connection_revision: account.connection_revision,
                connection: bridge_acp_connection(account.connection),
                state: bridge_acp_auth_state(account.state),
                usage: account.usage.map(bridge_acp_usage),
                last_successful_usage: account.last_successful_usage.map(bridge_acp_usage),
                active_operation: account
                    .active_operation
                    .map(bridge_acp_auth_active_operation),
                quota_restrictions: super::account_quota::bridge_quota_restrictions(
                    account.quota_restrictions,
                ),
            })
            .collect(),
    }
}

fn bridge_acp_connection(state: pl_studio_runtime::AcpConnectionState) -> BridgeAcpConnectionState {
    use pl_studio_runtime::AcpConnectionState as State;
    match state {
        State::Stopped => BridgeAcpConnectionState::Stopped,
        State::Starting => BridgeAcpConnectionState::Starting,
        State::Ready => BridgeAcpConnectionState::Ready,
        State::Stopping => BridgeAcpConnectionState::Stopping,
        State::Retrying {
            attempt,
            next_retry_at,
            failure,
        } => BridgeAcpConnectionState::Retrying {
            attempt,
            next_retry_at,
            failure: bridge_acp_auth_failure(failure),
        },
        State::Blocked { failure } => BridgeAcpConnectionState::Blocked {
            failure: bridge_acp_auth_failure(failure),
        },
    }
}

fn bridge_acp_auth_active_operation(
    operation: pl_studio_runtime::AcpAuthActiveOperation,
) -> BridgeAcpAuthActiveOperation {
    BridgeAcpAuthActiveOperation {
        operation_id: operation.operation_id,
        connection_revision: operation.connection_revision,
        action: bridge_auth_action(operation.action),
    }
}

fn bridge_auth_action(action: pl_studio_runtime::AcpAuthAction) -> BridgeAcpAuthAction {
    match action {
        pl_studio_runtime::AcpAuthAction::Check => BridgeAcpAuthAction::Check,
        pl_studio_runtime::AcpAuthAction::QueryUsage => BridgeAcpAuthAction::QueryUsage,
        pl_studio_runtime::AcpAuthAction::Restart => BridgeAcpAuthAction::Restart,
    }
}

fn bridge_acp_usage(usage: pl_studio_runtime::AcpUsageObservation) -> BridgeAcpUsageObservation {
    use pl_studio_runtime::{AcpQuotaRemaining, AcpUsageFailureCode, AcpUsageState};
    BridgeAcpUsageObservation {
        checked_at: usage.checked_at,
        state: match usage.state {
            AcpUsageState::Ready { groups } => BridgeAcpUsageState::Ready {
                groups: groups
                    .into_iter()
                    .map(|group| BridgeAcpQuotaGroup {
                        name: group.name,
                        limits: group
                            .limits
                            .into_iter()
                            .map(|limit| BridgeAcpQuotaLimit {
                                label: limit.label,
                                next_reset_at: limit.next_reset_at,
                                remaining: match limit.remaining {
                                    AcpQuotaRemaining::Percentage { value } => {
                                        BridgeAcpQuotaRemaining::Percentage { value }
                                    }
                                    AcpQuotaRemaining::Units { value } => {
                                        BridgeAcpQuotaRemaining::Units { value }
                                    }
                                    AcpQuotaRemaining::Unknown => BridgeAcpQuotaRemaining::Unknown,
                                    AcpQuotaRemaining::Disabled => {
                                        BridgeAcpQuotaRemaining::Disabled
                                    }
                                },
                            })
                            .collect(),
                    })
                    .collect(),
            },
            AcpUsageState::NotApplicable => BridgeAcpUsageState::NotApplicable,
            AcpUsageState::Unavailable => BridgeAcpUsageState::Unavailable,
            AcpUsageState::Failed { code } => BridgeAcpUsageState::Failed {
                code: match code {
                    AcpUsageFailureCode::Query => BridgeAcpUsageFailureCode::Query,
                    AcpUsageFailureCode::Timeout => BridgeAcpUsageFailureCode::Timeout,
                    AcpUsageFailureCode::Transport => BridgeAcpUsageFailureCode::Transport,
                    AcpUsageFailureCode::ResourceLimit => BridgeAcpUsageFailureCode::ResourceLimit,
                    AcpUsageFailureCode::InvalidResponse => {
                        BridgeAcpUsageFailureCode::InvalidResponse
                    }
                },
            },
        },
    }
}

fn bridge_acp_auth_state(state: pl_studio_runtime::AcpAuthState) -> BridgeAcpAuthState {
    match state {
        pl_studio_runtime::AcpAuthState::Unchecked => BridgeAcpAuthState::Unchecked,
        pl_studio_runtime::AcpAuthState::Checking { operation_id } => {
            BridgeAcpAuthState::Checking { operation_id }
        }
        pl_studio_runtime::AcpAuthState::Required {
            operation_id,
            methods,
            server,
        } => BridgeAcpAuthState::Required {
            operation_id,
            methods: methods.into_iter().map(bridge_acp_auth_method).collect(),
            server: bridge_acp_server(server),
        },
        pl_studio_runtime::AcpAuthState::Authenticating {
            operation_id,
            method_id,
        } => BridgeAcpAuthState::Authenticating {
            operation_id,
            method_id,
        },
        pl_studio_runtime::AcpAuthState::Verifying { operation_id } => {
            BridgeAcpAuthState::Verifying { operation_id }
        }
        pl_studio_runtime::AcpAuthState::Closing {
            operation_id,
            failure,
        } => BridgeAcpAuthState::Closing {
            operation_id,
            failure: failure.map(bridge_acp_auth_failure),
        },
        pl_studio_runtime::AcpAuthState::Verified { checked_at, server } => {
            BridgeAcpAuthState::Verified {
                checked_at,
                server: bridge_acp_server(server),
            }
        }
        pl_studio_runtime::AcpAuthState::Cancelling { operation_id } => {
            BridgeAcpAuthState::Cancelling { operation_id }
        }
        pl_studio_runtime::AcpAuthState::Cancelled => BridgeAcpAuthState::Cancelled,
        pl_studio_runtime::AcpAuthState::Failed { failure } => BridgeAcpAuthState::Failed {
            failure: bridge_acp_auth_failure(failure),
        },
    }
}

pub(crate) fn bridge_acp_auth_failure(
    failure: pl_studio_runtime::AcpAuthFailure,
) -> BridgeAcpAuthFailure {
    BridgeAcpAuthFailure {
        code: bridge_acp_failure_code(failure.code),
        stage: bridge_acp_failure_stage(failure.stage),
        message: failure.message,
        retryable: failure.retryable,
    }
}

pub(crate) fn bridge_acp_auth_method(
    method: pl_studio_runtime::AcpAuthMethod,
) -> BridgeAcpAuthMethod {
    BridgeAcpAuthMethod {
        id: method.id,
        name: method.name,
        description: method.description,
        kind: match method.kind {
            pl_studio_runtime::AcpAuthMethodKind::Agent => BridgeAcpAuthMethodKind::Agent,
            pl_studio_runtime::AcpAuthMethodKind::Terminal => BridgeAcpAuthMethodKind::Terminal,
            pl_studio_runtime::AcpAuthMethodKind::Unsupported => {
                BridgeAcpAuthMethodKind::Unsupported
            }
        },
    }
}

fn bridge_acp_server(
    server: Option<pl_studio_runtime::AcpServerInfo>,
) -> Option<BridgeAcpServerInfo> {
    server.map(|server| BridgeAcpServerInfo {
        name: server.name,
        title: server.title,
        version: server.version,
    })
}

fn bridge_acp_failure_code(
    code: pl_studio_runtime::AcpAuthFailureCode,
) -> BridgeAcpAuthFailureCode {
    match code {
        pl_studio_runtime::AcpAuthFailureCode::PreparationRequired => {
            BridgeAcpAuthFailureCode::PreparationRequired
        }
        pl_studio_runtime::AcpAuthFailureCode::InstallationInvalid => {
            BridgeAcpAuthFailureCode::InstallationInvalid
        }
        pl_studio_runtime::AcpAuthFailureCode::UnsupportedPlatform => {
            BridgeAcpAuthFailureCode::UnsupportedPlatform
        }
        pl_studio_runtime::AcpAuthFailureCode::ServerVersionMismatch => {
            BridgeAcpAuthFailureCode::ServerVersionMismatch
        }
        pl_studio_runtime::AcpAuthFailureCode::Startup => BridgeAcpAuthFailureCode::Startup,
        pl_studio_runtime::AcpAuthFailureCode::MissingExecutable => {
            BridgeAcpAuthFailureCode::MissingExecutable
        }
        pl_studio_runtime::AcpAuthFailureCode::Io => BridgeAcpAuthFailureCode::Io,
        pl_studio_runtime::AcpAuthFailureCode::UnsupportedVersion => {
            BridgeAcpAuthFailureCode::UnsupportedVersion
        }
        pl_studio_runtime::AcpAuthFailureCode::UnsupportedMethod => {
            BridgeAcpAuthFailureCode::UnsupportedMethod
        }
        pl_studio_runtime::AcpAuthFailureCode::Authentication => {
            BridgeAcpAuthFailureCode::Authentication
        }
        pl_studio_runtime::AcpAuthFailureCode::Probe => BridgeAcpAuthFailureCode::Probe,
        pl_studio_runtime::AcpAuthFailureCode::Protocol => BridgeAcpAuthFailureCode::Protocol,
        pl_studio_runtime::AcpAuthFailureCode::Transport => BridgeAcpAuthFailureCode::Transport,
        pl_studio_runtime::AcpAuthFailureCode::Timeout => BridgeAcpAuthFailureCode::Timeout,
        pl_studio_runtime::AcpAuthFailureCode::ResourceLimit => {
            BridgeAcpAuthFailureCode::ResourceLimit
        }
        pl_studio_runtime::AcpAuthFailureCode::Cancelled => BridgeAcpAuthFailureCode::Cancelled,
        pl_studio_runtime::AcpAuthFailureCode::ConfigChanged => {
            BridgeAcpAuthFailureCode::ConfigChanged
        }
        pl_studio_runtime::AcpAuthFailureCode::Cleanup => BridgeAcpAuthFailureCode::Cleanup,
    }
}

fn bridge_acp_failure_stage(stage: pl_studio_runtime::AcpAuthStage) -> BridgeAcpAuthStage {
    match stage {
        pl_studio_runtime::AcpAuthStage::Prepare => BridgeAcpAuthStage::Prepare,
        pl_studio_runtime::AcpAuthStage::Process => BridgeAcpAuthStage::Process,
        pl_studio_runtime::AcpAuthStage::Config => BridgeAcpAuthStage::Config,
        pl_studio_runtime::AcpAuthStage::Initialize => BridgeAcpAuthStage::Initialize,
        pl_studio_runtime::AcpAuthStage::Authenticate => BridgeAcpAuthStage::Authenticate,
        pl_studio_runtime::AcpAuthStage::Probe => BridgeAcpAuthStage::Probe,
        pl_studio_runtime::AcpAuthStage::Close => BridgeAcpAuthStage::Close,
        pl_studio_runtime::AcpAuthStage::Cleanup => BridgeAcpAuthStage::Cleanup,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::studio::types::{
        BridgeAccountQuotaRestriction, BridgeAccountQuotaRestrictionReason,
    };

    #[test]
    fn acp_auth_action_maps_restart_in_both_directions() {
        assert_eq!(
            protocol_auth_action(BridgeAcpAuthAction::Restart),
            pl_studio_runtime::AcpAuthAction::Restart,
        );
        assert_eq!(
            bridge_auth_action(pl_studio_runtime::AcpAuthAction::Restart),
            BridgeAcpAuthAction::Restart,
        );
        assert_eq!(
            protocol_auth_action(BridgeAcpAuthAction::Check),
            pl_studio_runtime::AcpAuthAction::Check,
        );
        assert_eq!(
            bridge_auth_action(pl_studio_runtime::AcpAuthAction::QueryUsage),
            BridgeAcpAuthAction::QueryUsage,
        );
    }

    #[test]
    fn acp_auth_snapshot_preserves_quota_restrictions() {
        let snapshot = bridge_acp_auth_snapshot(pl_studio_runtime::AcpAuthSnapshot {
            revision: 9,
            updated_at: 1_760_000_010,
            accounts: vec![pl_studio_runtime::AcpAuthAccount {
                account_id: "acp-1".into(),
                connection_revision: 3,
                connection: pl_studio_runtime::AcpConnectionState::Ready,
                state: pl_studio_runtime::AcpAuthState::Verified {
                    checked_at: 1_760_000_000,
                    server: None,
                },
                usage: None,
                last_successful_usage: None,
                active_operation: None,
                quota_restrictions: vec![pl_studio_runtime::AccountQuotaRestriction {
                    reason: pl_studio_runtime::AccountQuotaRestrictionReason::Expired,
                    model_id: None,
                    next_check_at: Some(1_760_000_600),
                    pending_verification: true,
                }],
            }],
        });
        assert_eq!(snapshot.accounts.len(), 1);
        assert_eq!(
            snapshot.accounts[0].quota_restrictions,
            vec![BridgeAccountQuotaRestriction {
                reason: BridgeAccountQuotaRestrictionReason::Expired,
                model_id: None,
                next_check_at: Some(1_760_000_600),
                pending_verification: true,
            }]
        );
    }

    #[test]
    fn acp_auth_snapshot_keeps_failed_usage_separate_from_last_successful_usage() {
        let snapshot = bridge_acp_auth_snapshot(pl_studio_runtime::AcpAuthSnapshot {
            revision: 12,
            updated_at: 1_760_000_210,
            accounts: vec![pl_studio_runtime::AcpAuthAccount {
                account_id: "acp-1".into(),
                connection_revision: 3,
                connection: pl_studio_runtime::AcpConnectionState::Ready,
                state: pl_studio_runtime::AcpAuthState::Verified {
                    checked_at: 1_760_000_000,
                    server: None,
                },
                usage: Some(pl_studio_runtime::AcpUsageObservation {
                    checked_at: 1_760_000_200,
                    state: pl_studio_runtime::AcpUsageState::Failed {
                        code: pl_studio_runtime::AcpUsageFailureCode::Timeout,
                    },
                }),
                last_successful_usage: Some(pl_studio_runtime::AcpUsageObservation {
                    checked_at: 1_760_000_050,
                    state: pl_studio_runtime::AcpUsageState::Ready {
                        groups: vec![pl_studio_runtime::AcpQuotaGroup {
                            name: "Gemini".into(),
                            limits: vec![pl_studio_runtime::AcpQuotaLimit {
                                label: "5h".into(),
                                remaining: pl_studio_runtime::AcpQuotaRemaining::Percentage {
                                    value: 40,
                                },
                                next_reset_at: Some(1_760_003_600),
                            }],
                        }],
                    },
                }),
                active_operation: None,
                quota_restrictions: Vec::new(),
            }],
        });
        let account = &snapshot.accounts[0];
        assert_eq!(
            account.usage,
            Some(BridgeAcpUsageObservation {
                checked_at: 1_760_000_200,
                state: BridgeAcpUsageState::Failed {
                    code: BridgeAcpUsageFailureCode::Timeout,
                },
            })
        );
        assert_eq!(
            account.last_successful_usage,
            Some(BridgeAcpUsageObservation {
                checked_at: 1_760_000_050,
                state: BridgeAcpUsageState::Ready {
                    groups: vec![BridgeAcpQuotaGroup {
                        name: "Gemini".into(),
                        limits: vec![BridgeAcpQuotaLimit {
                            label: "5h".into(),
                            remaining: BridgeAcpQuotaRemaining::Percentage { value: 40 },
                            next_reset_at: Some(1_760_003_600),
                        }],
                    }],
                },
            })
        );
    }
}
