use super::super::StudioRuntime;
use crate::protocol::*;
use anyhow::Result;
use pl_model::config::AccountId;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::account_usage::supports_account_usage;

#[cfg(test)]
thread_local! {
    pub(super) static TARGET_PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn read(
    runtime: &StudioRuntime,
    target: &AccountObservationTarget,
) -> Result<AccountDomainFrame> {
    read_changed(runtime, target, None, &[]).map(|frame| {
        frame
            .expect("a query without a previous revision always returns a frame")
            .0
    })
}

pub(super) fn read_changed(
    runtime: &StudioRuntime,
    target: &AccountObservationTarget,
    previous: Option<Option<u64>>,
    cancellation: &[&CancellationToken],
) -> Result<Option<(AccountDomainFrame, Option<u64>)>> {
    // These topics have per-target change clocks, while the wire stamp still represents
    // the source revision used by existing command receipts and clients.
    let frame = match target {
        AccountObservationTarget::ChatGptLogin { login_id } => {
            let snapshot = runtime.chatgpt_auth.read(login_id)?;
            AccountDomainFrame::ChatGptLogin {
                stamp: runtime
                    .resource_stamp(format!("chatgpt-login:{login_id}"), snapshot.revision),
                snapshot,
            }
        }
        AccountObservationTarget::Summaries => {
            return runtime
                .config_runtime
                .with_observed_snapshot(cancellation, |config, _| {
                    if previous == Some(Some(config.revision)) {
                        return Ok(None);
                    }
                    let mut accounts = Vec::with_capacity(config.config.models.accounts.len());
                    let desired = config.canonical_config();
                    let account_catalog = desired
                        .models
                        .accounts
                        .values()
                        .any(|account| account.template_id().is_some())
                        .then(pl_model::config::builtin_account_catalog)
                        .transpose()?;
                    let default = desired
                        .mode_model_routes
                        .get(&crate::mode::ThreadModeId::auto())
                        .map(|route| &route.account_id);
                    for (id, account) in &desired.models.accounts {
                        accounts.push(AccountSummary {
                            identity: AccountIdentity::Native {
                                account_id: id.to_string(),
                            },
                            name: account.name.clone(),
                            display_endpoint: display_endpoint(&account.base_url),
                            chatgpt_account: account.chatgpt_account.clone(),
                            brand_key: account.template_id().and_then(|template_id| {
                                account_catalog
                                    .as_ref()?
                                    .templates
                                    .iter()
                                    .find(|template| template.id == *template_id)?
                                    .icon_key
                                    .clone()
                            }),
                            is_default: default == Some(id),
                            billing_kind: Some(account.billing_kind()?),
                            billing_policy: Some(account.billing_policy()?),
                            billing_policy_override: account.billing_policy.clone(),
                            credential_ready: Some(
                                account.protocol
                                    == pl_model::protocol::providers::openai::COMPATIBLE_ID
                                    || account.resolved_bearer_token().is_some()
                                    || account.chatgpt_session.is_some(),
                            ),
                            usage_query_revision: config.usage_query_revision(id),
                            native_enabled: Some(account.enabled),
                            acp_enabled: None,
                            acp_connection_revision: None,
                            acp_template: None,
                            capabilities: AccountCapabilities {
                                set_default: true,
                                edit: true,
                                remove: true,
                                query_usage: supports_account_usage(account),
                                sync_models: account.discovery_profile()?.is_some(),
                                edit_models: true,
                                acp_auth: false,
                            },
                        });
                    }
                    for account in runtime
                        .acp_accounts
                        .settings_view(config.revision, &config.acp)?
                    {
                        let supports_usage = config
                            .acp
                            .definitions
                            .get(&account.account_id)
                            .is_some_and(|entry| {
                                entry.definition.enabled
                                    && crate::studio::runtime::acp_accounts::AcpAccountRuntime::definition_supports_usage(
                                        &entry.definition,
                                    )
                            });
                        accounts.push(AccountSummary {
                            identity: AccountIdentity::Acp {
                                account_id: account.account_id,
                            },
                            name: account.name,
                            display_endpoint: None,
                            chatgpt_account: None,
                            brand_key: account
                                .template
                                .map(|template| template.as_str().to_owned()),
                            is_default: false,
                            billing_kind: None,
                            billing_policy: None,
                            billing_policy_override: None,
                            credential_ready: None,
                            usage_query_revision: None,
                            native_enabled: None,
                            acp_enabled: Some(account.enabled),
                            acp_connection_revision: Some(account.connection_revision),
                            acp_template: account.template,
                            capabilities: AccountCapabilities {
                                set_default: false,
                                edit: true,
                                remove: true,
                                query_usage: supports_usage,
                                sync_models: false,
                                edit_models: false,
                                acp_auth: true,
                            },
                        });
                    }
                    let frame = AccountDomainFrame::Summaries {
                        stamp: runtime.resource_stamp("settings", config.revision),
                        accounts,
                        acp_diagnostics: config
                            .acp
                            .diagnostics
                            .iter()
                            .map(|diagnostic| StudioAcpDefinitionDiagnostic {
                                file_name: diagnostic
                                    .path
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned(),
                                message: "ACP定义无法加载，请检查文件格式和必填字段。".into(),
                            })
                            .collect(),
                    };
                    Ok(Some((frame, Some(config.revision))))
                });
        }
        AccountObservationTarget::Detail { identity } => {
            return runtime.config_runtime.with_account_projection(
                identity,
                cancellation,
                |config, _, revisions| {
                    let revision = revisions.map(|(settings, _)| settings);
                    if previous == Some(revision) {
                        return Ok(None);
                    }
                    #[cfg(test)]
                    TARGET_PROJECTIONS.set(TARGET_PROJECTIONS.get() + 1);
                    let account = match identity {
                        AccountIdentity::Native { account_id } => {
                            let id = AccountId::new(account_id)?;
                            config
                                .canonical_config()
                                .models
                                .accounts
                                .get(&id)
                                .map(|account| {
                                    super::super::settings_api::account_settings(
                                        config, &id, account,
                                    )
                                    .map(Box::new)
                                    .map(AccountDetail::Native)
                                })
                                .transpose()?
                        }
                        AccountIdentity::Acp { account_id } => runtime
                            .acp_accounts
                            .account_settings_view(config.revision, &config.acp, account_id)?
                            .map(AccountDetail::Acp),
                    };
                    let frame = AccountDomainFrame::Detail {
                        stamp: runtime.resource_stamp("settings", config.revision),
                        identity: identity.clone(),
                        account,
                    };
                    Ok(Some((frame, revision)))
                },
            );
        }
        AccountObservationTarget::Models { account_id } => {
            let id = AccountId::new(account_id)?;
            let identity = AccountIdentity::Native {
                account_id: account_id.clone(),
            };
            return runtime.config_runtime.with_account_projection(
                &identity,
                cancellation,
                |config, catalog, revisions| {
                    let revision = revisions.map(|(_, catalog)| catalog);
                    if previous == Some(revision) {
                        return Ok(None);
                    }
                    #[cfg(test)]
                    TARGET_PROJECTIONS.set(TARGET_PROJECTIONS.get() + 1);
                    let value = config
                        .config
                        .models
                        .accounts
                        .get(&id)
                        .map(|account| {
                            let status = catalog.catalogs.get(&id).cloned().ok_or_else(|| {
                                anyhow::anyhow!("account catalog status is missing")
                            })?;
                            super::super::settings_api::account_model_catalog(
                                account_id, account, status,
                            )
                        })
                        .transpose()?;
                    let frame = AccountDomainFrame::Models {
                        stamp: runtime.resource_stamp("model-catalog", catalog.revision),
                        account_id: account_id.clone(),
                        catalog: value,
                    };
                    Ok(Some((frame, revision)))
                },
            );
        }
        AccountObservationTarget::Usage => {
            let (revision, accounts) = runtime.account_usage.observations();
            AccountDomainFrame::Usage {
                stamp: runtime.resource_stamp("account-usage", revision),
                accounts,
            }
        }
        AccountObservationTarget::AcpAuth => {
            let snapshot = runtime.acp_accounts.read_state();
            AccountDomainFrame::AcpAuth {
                stamp: runtime.resource_stamp("acp-auth", snapshot.revision),
                snapshot,
            }
        }
        AccountObservationTarget::AcpInstall => {
            let snapshot = runtime.acp_install.read_state();
            AccountDomainFrame::AcpInstall {
                stamp: runtime.resource_stamp("acp-install", snapshot.revision),
                snapshot,
            }
        }
        AccountObservationTarget::AcpLocalDetection => {
            let snapshot = runtime.read_acp_local_detection_state();
            AccountDomainFrame::AcpLocalDetection {
                stamp: runtime.resource_stamp("acp-local-detection", snapshot.revision),
                snapshot,
            }
        }
    };
    Ok(Some((frame, None)))
}

fn display_endpoint(base_url: &str) -> Option<String> {
    let parsed = Url::parse(base_url).ok()?;
    if !parsed.has_host() {
        return None;
    }
    let origin = parsed.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}
