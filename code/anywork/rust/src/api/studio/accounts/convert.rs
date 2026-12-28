use super::types::*;
use crate::api::studio::convert::{
    account_quota::bridge_quota_restrictions,
    acp::{bridge_acp_account_settings, bridge_acp_auth_snapshot},
    acp_detection::bridge_acp_local_detection_snapshot,
    acp_install::bridge_acp_install_snapshot,
    chatgpt_auth::bridge_chatgpt_login_snapshot,
    settings::{bridge_account_settings, bridge_model_catalog_account},
};
use crate::api::studio::types::BridgeResourceStamp;
use pl_studio_runtime as p;

impl From<BridgeAccountIdentity> for p::AccountIdentity {
    fn from(value: BridgeAccountIdentity) -> Self {
        match value {
            BridgeAccountIdentity::Native { account_id } => Self::Native { account_id },
            BridgeAccountIdentity::Acp { account_id } => Self::Acp { account_id },
        }
    }
}

impl From<p::AccountIdentity> for BridgeAccountIdentity {
    fn from(value: p::AccountIdentity) -> Self {
        match value {
            p::AccountIdentity::Native { account_id } => Self::Native { account_id },
            p::AccountIdentity::Acp { account_id } => Self::Acp { account_id },
        }
    }
}

impl From<BridgeAccountObservationTarget> for p::AccountObservationTarget {
    fn from(value: BridgeAccountObservationTarget) -> Self {
        match value {
            BridgeAccountObservationTarget::Summaries => Self::Summaries,
            BridgeAccountObservationTarget::Detail { identity } => Self::Detail {
                identity: identity.into(),
            },
            BridgeAccountObservationTarget::Models { account_id } => Self::Models { account_id },
            BridgeAccountObservationTarget::Usage => Self::Usage,
            BridgeAccountObservationTarget::AcpAuth => Self::AcpAuth,
            BridgeAccountObservationTarget::AcpInstall => Self::AcpInstall,
            BridgeAccountObservationTarget::AcpLocalDetection => Self::AcpLocalDetection,
            BridgeAccountObservationTarget::ChatGptLogin { login_id } => {
                Self::ChatGptLogin { login_id }
            }
        }
    }
}

fn stamp(value: p::ResourceStamp) -> BridgeResourceStamp {
    BridgeResourceStamp {
        resource_key: value.resource_key,
        owner_epoch: value.owner_epoch,
        revision: value.revision,
    }
}

pub(super) fn frame(value: p::AccountDomainFrame) -> BridgeAccountDomainFrame {
    match value {
        p::AccountDomainFrame::Summaries {
            stamp: source,
            accounts,
            acp_diagnostics,
        } => BridgeAccountDomainFrame::Summaries {
            stamp: stamp(source),
            accounts: accounts
                .into_iter()
                .map(|account| BridgeAccountSummary {
                    identity: account.identity.into(),
                    name: account.name,
                    brand_key: account.brand_key,
                    display_endpoint: account.display_endpoint,
                    chatgpt_account: account.chatgpt_account.map(Into::into),
                    chatgpt_connection: account.chatgpt_connection.map(Into::into),
                    is_default: account.is_default,
                    billing_kind: account.billing_kind.map(Into::into),
                    billing_policy: account.billing_policy.map(Into::into),
                    billing_policy_override: account.billing_policy_override.map(Into::into),
                    credential_ready: account.credential_ready,
                    usage_query_revision: account.usage_query_revision,
                    native_enabled: account.native_enabled,
                    acp_enabled: account.acp_enabled,
                    acp_connection_revision: account.acp_connection_revision,
                    acp_template: account
                        .acp_template
                        .map(crate::api::studio::convert::acp::bridge_acp_provider),
                    capabilities: BridgeAccountCapabilities {
                        set_default: account.capabilities.set_default,
                        edit: account.capabilities.edit,
                        remove: account.capabilities.remove,
                        query_usage: account.capabilities.query_usage,
                        sync_models: account.capabilities.sync_models,
                        edit_models: account.capabilities.edit_models,
                        acp_auth: account.capabilities.acp_auth,
                    },
                })
                .collect(),
            acp_diagnostics: acp_diagnostics
                .into_iter()
                .map(|diagnostic| BridgeAcpDefinitionDiagnostic {
                    file_name: diagnostic.file_name,
                    message: diagnostic.message,
                })
                .collect(),
        },
        p::AccountDomainFrame::Detail {
            stamp: source,
            identity,
            account,
        } => BridgeAccountDomainFrame::Detail {
            stamp: stamp(source),
            identity: identity.into(),
            account: account.map(|account| match account {
                p::AccountDetail::Native(account) => {
                    BridgeAccountDetail::Native(Box::new(bridge_account_settings(*account)))
                }
                p::AccountDetail::Acp(account) => {
                    BridgeAccountDetail::Acp(bridge_acp_account_settings(account))
                }
            }),
        },
        p::AccountDomainFrame::Models {
            stamp: source,
            account_id,
            catalog,
        } => BridgeAccountDomainFrame::Models {
            stamp: stamp(source),
            account_id,
            catalog: catalog.map(bridge_model_catalog_account),
        },
        p::AccountDomainFrame::Usage {
            stamp: source,
            accounts,
        } => BridgeAccountDomainFrame::Usage {
            stamp: stamp(source),
            accounts: accounts.into_iter().map(usage).collect(),
        },
        p::AccountDomainFrame::AcpAuth {
            stamp: source,
            snapshot,
        } => BridgeAccountDomainFrame::AcpAuth {
            stamp: stamp(source),
            snapshot: bridge_acp_auth_snapshot(snapshot),
        },
        p::AccountDomainFrame::AcpInstall {
            stamp: source,
            snapshot,
        } => BridgeAccountDomainFrame::AcpInstall {
            stamp: stamp(source),
            snapshot: bridge_acp_install_snapshot(snapshot),
        },
        p::AccountDomainFrame::AcpLocalDetection {
            stamp: source,
            snapshot,
        } => BridgeAccountDomainFrame::AcpLocalDetection {
            stamp: stamp(source),
            snapshot: bridge_acp_local_detection_snapshot(snapshot),
        },
        p::AccountDomainFrame::ChatGptLogin {
            stamp: source,
            snapshot,
        } => BridgeAccountDomainFrame::ChatGptLogin {
            stamp: stamp(source),
            snapshot: bridge_chatgpt_login_snapshot(snapshot),
        },
    }
}

fn usage(value: p::AccountUsageObservation) -> BridgeAccountUsageObservation {
    BridgeAccountUsageObservation {
        account_id: value.account_id,
        query_revision: value.query_revision,
        revision: value.revision,
        phase: match value.phase {
            p::AccountUsagePhase::Unchecked => BridgeAccountUsagePhase::Unchecked,
            p::AccountUsagePhase::Querying => BridgeAccountUsagePhase::Querying,
            p::AccountUsagePhase::Succeeded => BridgeAccountUsagePhase::Succeeded,
            p::AccountUsagePhase::Unsupported => BridgeAccountUsagePhase::Unsupported,
            p::AccountUsagePhase::MissingCredential => BridgeAccountUsagePhase::MissingCredential,
            p::AccountUsagePhase::Failed => BridgeAccountUsagePhase::Failed,
        },
        operation_id: value.operation_id,
        checked_at: value.checked_at,
        failure: value.failure.map(|failure| BridgeAccountUsageFailure {
            code: match failure.code {
                p::AccountUsageFailureCode::Configuration => {
                    BridgeAccountUsageFailureCode::Configuration
                }
                p::AccountUsageFailureCode::Query => BridgeAccountUsageFailureCode::Query,
                p::AccountUsageFailureCode::Cancelled => BridgeAccountUsageFailureCode::Cancelled,
                p::AccountUsageFailureCode::TaskFailed => BridgeAccountUsageFailureCode::TaskFailed,
            },
            retryable: failure.retryable,
        }),
        last_good: value.last_good.map(|good| BridgeAccountUsageSuccess {
            checked_at: good.checked_at,
            value: match good.value {
                p::AccountUsageValue::Balance {
                    available,
                    balances,
                } => BridgeAccountUsageValue::Balance {
                    available,
                    balances: balances
                        .into_iter()
                        .map(|item| BridgeAccountMoneyBalance {
                            currency: item.currency,
                            total: item.total,
                            granted: item.granted,
                            topped_up: item.topped_up,
                        })
                        .collect(),
                },
                p::AccountUsageValue::Subscription { level, quotas } => {
                    BridgeAccountUsageValue::Subscription {
                        level,
                        quotas: quotas
                            .into_iter()
                            .map(|item| BridgeAccountQuota {
                                window: match item.window {
                                    p::AccountQuotaWindow::FiveHour => {
                                        BridgeAccountQuotaWindow::FiveHour
                                    }
                                    p::AccountQuotaWindow::Weekly => {
                                        BridgeAccountQuotaWindow::Weekly
                                    }
                                    p::AccountQuotaWindow::McpMonthly => {
                                        BridgeAccountQuotaWindow::McpMonthly
                                    }
                                    p::AccountQuotaWindow::Other(value) => {
                                        BridgeAccountQuotaWindow::Other(value)
                                    }
                                },
                                percentage: item.percentage,
                                used: item.used,
                                total: item.total,
                                remaining: item.remaining,
                                reset_at: item.reset_at,
                                details: item
                                    .details
                                    .into_iter()
                                    .map(|item| BridgeAccountQuotaDetail {
                                        name: item.name,
                                        used: item.used,
                                        total: item.total,
                                        percentage: item.percentage,
                                    })
                                    .collect(),
                            })
                            .collect(),
                    }
                }
            },
        }),
        quota_restrictions: bridge_quota_restrictions(value.quota_restrictions),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::studio::types::BridgeAcpLocalDetectionState;

    #[test]
    fn acp_local_detection_account_observation_preserves_stamp_and_snapshot() {
        let target: p::AccountObservationTarget =
            BridgeAccountObservationTarget::AcpLocalDetection.into();
        assert_eq!(target, p::AccountObservationTarget::AcpLocalDetection);

        let value = frame(p::AccountDomainFrame::AcpLocalDetection {
            stamp: p::ResourceStamp {
                resource_key: "acp-local-detection".into(),
                owner_epoch: "detection-owner".into(),
                revision: 17,
            },
            snapshot: p::AcpLocalDetectionSnapshot {
                revision: 17,
                operation_id: Some("current-op".into()),
                state: p::AcpLocalDetectionState::Available {
                    program: "/a path/agent".into(),
                    version: "1.2.3".into(),
                },
            },
        });
        let BridgeAccountDomainFrame::AcpLocalDetection { stamp, snapshot } = value else {
            panic!("wrong account domain frame");
        };
        assert_eq!(stamp.resource_key, "acp-local-detection");
        assert_eq!(stamp.owner_epoch, "detection-owner");
        assert_eq!(stamp.revision, 17);
        assert_eq!(snapshot.revision, stamp.revision);
        assert_eq!(snapshot.operation_id.as_deref(), Some("current-op"));
        assert_eq!(
            snapshot.state,
            BridgeAcpLocalDetectionState::Available {
                program: "/a path/agent".into(),
                version: "1.2.3".into(),
            }
        );
    }

    #[test]
    fn usage_account_observation_preserves_quota_restrictions() {
        let value = frame(p::AccountDomainFrame::Usage {
            stamp: p::ResourceStamp {
                resource_key: "account-usage".into(),
                owner_epoch: "usage-owner".into(),
                revision: 5,
            },
            accounts: vec![p::AccountUsageObservation {
                account_id: "native-1".into(),
                query_revision: 2,
                revision: 5,
                phase: p::AccountUsagePhase::Succeeded,
                operation_id: None,
                checked_at: Some(1_760_000_000),
                failure: None,
                last_good: None,
                quota_restrictions: vec![
                    p::AccountQuotaRestriction {
                        reason: p::AccountQuotaRestrictionReason::InsufficientBalance,
                        model_id: None,
                        next_check_at: Some(1_760_000_300),
                        pending_verification: false,
                    },
                    p::AccountQuotaRestriction {
                        reason: p::AccountQuotaRestrictionReason::Exhausted,
                        model_id: Some("glm-5".into()),
                        next_check_at: None,
                        pending_verification: true,
                    },
                ],
            }],
        });
        let BridgeAccountDomainFrame::Usage { accounts, .. } = value else {
            panic!("wrong account domain frame");
        };
        assert_eq!(accounts.len(), 1);
        assert_eq!(
            accounts[0].quota_restrictions,
            vec![
                crate::api::studio::types::BridgeAccountQuotaRestriction {
                    reason: crate::api::studio::types::BridgeAccountQuotaRestrictionReason::InsufficientBalance,
                    model_id: None,
                    next_check_at: Some(1_760_000_300),
                    pending_verification: false,
                },
                crate::api::studio::types::BridgeAccountQuotaRestriction {
                    reason: crate::api::studio::types::BridgeAccountQuotaRestrictionReason::Exhausted,
                    model_id: Some("glm-5".into()),
                    next_check_at: None,
                    pending_verification: true,
                },
            ]
        );
    }
}
