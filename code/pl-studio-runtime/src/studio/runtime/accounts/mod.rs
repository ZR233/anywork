//! Transport-neutral account reads, commands and bounded observations over the original owners.

mod agy_reference;
mod observation;
mod projection;

pub use crate::{
    AccountDomainFrame, AccountIdentity, AccountObservationTarget, CreateAccountRequest,
    PatchAccountRequest, SetAccountModelAutoCompactRequest, SetAccountModelConnectionRequest,
    SyncAccountModelsReply, SyncAccountModelsRequest,
};
pub use observation::AccountObservation;

use super::StudioRuntime;
use anyhow::Result;

impl super::AccountServices {
    pub(super) fn resource_stamp(
        &self,
        key: impl Into<String>,
        revision: u64,
    ) -> crate::ResourceStamp {
        super::command_receipts::resource_stamp(&self.owner_epoch, key, revision)
    }

    // Supervisors retain ownership through cancellation. Shutdown joins each independently.
    pub(super) fn signal_cancel(&self) {
        self.acp_accounts.signal_cancel();
        self.chatgpt_auth.signal_cancel();
        self.acp_install.signal_cancel();
        self.acp_detection.signal_cancel();
    }
}

#[derive(Clone, Copy)]
pub struct StudioAccountsHandle<'a> {
    pub(in crate::studio::runtime) runtime: &'a StudioRuntime,
}

impl StudioRuntime {
    pub fn accounts(&self) -> StudioAccountsHandle<'_> {
        StudioAccountsHandle { runtime: self }
    }
}

impl StudioAccountsHandle<'_> {
    /// Opens one independent display demand. Registration precedes every possible baseline read.
    /// No query, read, open or resynchronization contacts a provider or mutates settings.
    pub fn open_observation(self, target: AccountObservationTarget) -> Result<AccountObservation> {
        observation::open(
            self.runtime.lifecycle.observations.readers_cancellation(),
            self.runtime.accounts.clone(),
            target,
        )
    }

    /// Reads precisely one domain/target. A stamp can only satisfy that domain's observation barrier.
    pub fn read_domain(self, target: &AccountObservationTarget) -> Result<AccountDomainFrame> {
        projection::read(&self.runtime.accounts, target)
    }

    pub fn observe_model_catalog(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::LatestObservation<crate::StudioModelCatalogStateSnapshot> {
        crate::config::observation::observe_model_catalog(
            &self.runtime.config_runtime,
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    pub fn observe_acp_auth(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::LatestObservation<crate::AcpAuthSnapshot> {
        self.runtime.accounts.acp_accounts.observe_acp_auth(
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    pub fn observe_acp_install(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::LatestObservation<crate::AcpInstallSnapshot> {
        self.runtime.accounts.acp_install.observe_acp_install(
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    pub fn observe_acp_local_detection(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::LatestObservation<crate::AcpLocalDetectionSnapshot> {
        self.runtime
            .accounts
            .acp_detection
            .observe_acp_local_detection(
                self.runtime.owner_epoch(),
                cancellation,
                self.runtime.lifecycle.observations.readers_cancellation(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AccountSummary;
    use crate::{StudioHostKind, StudioRuntimeOptions};

    #[tokio::test]
    async fn acp_service_directory_summaries_project_published_safe_diagnostics() -> Result<()> {
        let home = tempfile::tempdir()?;
        let definitions = home.path().join("acp");
        std::fs::create_dir(&definitions)?;
        for (id, enabled) in [("enabled", true), ("disabled", false)] {
            std::fs::write(
                definitions.join(format!("{id}.toml")),
                format!(
                    "schema_version=1\nid='{id}'\ndisplay_name='{id}'\nenabled={enabled}\ncommand='missing-acp-command'\nenv={{ TOKEN='private-valid-env' }}"
                ),
            )?;
        }
        std::fs::write(
            definitions.join("bad.toml"),
            "schema_version=1\nid='bad'\ncommand='agent'\nenv={ TOKEN = [ 'private-invalid-env' ] }",
        )?;
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(home.path().to_owned()),
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        let baseline = runtime
            .accounts()
            .read_domain(&AccountObservationTarget::Summaries)?;
        let summaries = runtime
            .accounts()
            .open_observation(AccountObservationTarget::Summaries)?;
        assert_eq!(summaries.next().await?, Some(baseline.clone()));
        let removed = runtime
            .accounts()
            .open_observation(AccountObservationTarget::Detail {
                identity: AccountIdentity::Acp {
                    account_id: "disabled".into(),
                },
            })?;
        let kept = runtime
            .accounts()
            .open_observation(AccountObservationTarget::Detail {
                identity: AccountIdentity::Acp {
                    account_id: "enabled".into(),
                },
            })?;
        assert!(matches!(
            removed.next().await?,
            Some(AccountDomainFrame::Detail {
                account: Some(_),
                ..
            })
        ));
        assert!(matches!(
            kept.next().await?,
            Some(AccountDomainFrame::Detail {
                account: Some(_),
                ..
            })
        ));
        let AccountDomainFrame::Summaries {
            accounts,
            acp_diagnostics,
            ..
        } = &baseline
        else {
            panic!("expected summaries");
        };
        let acp: Vec<&AccountSummary> = accounts
            .iter()
            .filter(|account| matches!(account.identity, AccountIdentity::Acp { .. }))
            .collect();
        assert_eq!(acp.len(), 2, "bad definitions must not hide valid services");
        for (id, enabled) in [("enabled", true), ("disabled", false)] {
            let summary = acp
                .iter()
                .find(|account| {
                    account.identity
                        == AccountIdentity::Acp {
                            account_id: id.into(),
                        }
                })
                .expect("valid ACP service");
            assert_eq!(summary.acp_enabled, Some(enabled));
            assert!(summary.acp_connection_revision.is_some());
            assert_eq!(summary.credential_ready, None);
        }
        assert_eq!(acp_diagnostics.len(), 1);
        assert_eq!(acp_diagnostics[0].file_name, "bad.toml");
        assert_eq!(
            acp_diagnostics[0].message,
            "ACP定义无法加载，请检查文件格式和必填字段。"
        );
        let wire = serde_json::to_string(&baseline)?;
        for private in [
            "private-valid-env",
            "private-invalid-env",
            "TOKEN",
            "schema_version",
            &*home.path().to_string_lossy(),
        ] {
            assert!(
                !wire.contains(private),
                "summaries leaked private definition data"
            );
        }
        // Read only the published owner snapshot, never rescan files on a list read.
        std::fs::remove_file(definitions.join("bad.toml"))?;
        std::fs::remove_file(definitions.join("disabled.toml"))?;
        assert_eq!(
            runtime
                .accounts()
                .read_domain(&AccountObservationTarget::Summaries)?,
            baseline
        );
        let committed = runtime.config_runtime.reload_acp_definitions()?;
        let AccountDomainFrame::Summaries {
            stamp,
            accounts,
            acp_diagnostics,
        } = summaries.next().await?.expect("ACP reload wakes summaries")
        else {
            panic!("expected summaries");
        };
        assert_eq!(stamp.revision, committed.revision);
        assert!(matches!(
            removed.next().await?,
            Some(AccountDomainFrame::Detail { stamp, account: None, .. })
                if stamp.revision == committed.revision
        ));
        let projections = projection::TARGET_PROJECTIONS.get();
        assert!(futures::poll!(Box::pin(kept.next())).is_pending());
        assert_eq!(projection::TARGET_PROJECTIONS.get(), projections);
        assert!(acp_diagnostics.is_empty());
        assert_eq!(
            accounts
                .iter()
                .filter(|account| matches!(account.identity, AccountIdentity::Acp { .. }))
                .count(),
            1
        );
        summaries.close().await?;
        removed.close().await?;
        kept.close().await?;
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn configuration_account_observations_close_independently_and_with_the_runtime()
    -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = crate::ConfigStore::new(
            crate::ConfigPaths::from_config_dir(home.path()),
            crate::config::test_config_environment(),
        );
        store.save(&crate::StudioConfig::default_config()?)?;
        let runtime = StudioRuntime::initialize_acp_cli(StudioRuntimeOptions {
            studio_home: Some(home.path().to_owned()),
            host: StudioHostKind::Cli,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        let config = runtime.config_runtime.read()?;
        let (id, _) = config.config.models.accounts.first_key_value().unwrap();
        let summaries = runtime
            .accounts()
            .open_observation(AccountObservationTarget::Summaries)?;
        let detail = runtime
            .accounts()
            .open_observation(AccountObservationTarget::Detail {
                identity: AccountIdentity::Native {
                    account_id: id.to_string(),
                },
            })?;
        let models = runtime
            .accounts()
            .open_observation(AccountObservationTarget::Models {
                account_id: id.to_string(),
            })?;
        let independent = runtime
            .accounts()
            .open_observation(AccountObservationTarget::Summaries)?;
        independent.close().await?;
        assert!(independent.next().await?.is_none());
        assert!(summaries.next().await?.is_some());
        assert!(detail.next().await?.is_some());
        assert!(models.next().await?.is_some());

        runtime.config_runtime.update(config.revision, |desired| {
            let mut next = desired.clone();
            next.models.accounts.insert(
                crate::AccountId::new("unrelated-fixture")?,
                pl_model::config::AccountConfig::from_explicit_models(
                    pl_model::protocol::providers::openai::compatible_endpoint(
                        "Unrelated fixture",
                        "http://127.0.0.1:1",
                    ),
                    vec![pl_model::model::CatalogModel::compatible("manual-model")],
                ),
            );
            Ok(next)
        })?;
        assert!(summaries.next().await?.is_some());
        let projections = projection::TARGET_PROJECTIONS.get();
        let mut summaries_next = Box::pin(summaries.next());
        let mut detail_next = Box::pin(detail.next());
        let mut models_next = Box::pin(models.next());
        assert!(futures::poll!(&mut summaries_next).is_pending());
        assert!(futures::poll!(&mut detail_next).is_pending());
        assert!(futures::poll!(&mut models_next).is_pending());
        assert_eq!(projection::TARGET_PROJECTIONS.get(), projections);
        runtime.shutdown_runtime().await?;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            assert!(summaries_next.await?.is_none());
            assert!(detail_next.await?.is_none());
            assert!(models_next.await?.is_none());
            anyhow::Ok(())
        })
        .await??;
        summaries.close().await?;
        detail.close().await?;
        models.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn acp_summaries_project_query_usage_capability_from_strategy_and_enabled_state()
    -> Result<()> {
        let home = tempfile::tempdir()?;
        let definitions = home.path().join("acp");
        std::fs::create_dir(&definitions)?;
        std::fs::write(
            definitions.join("template-enabled.toml"),
            crate::config::AcpServiceDefinition::template(
                "template-enabled".into(),
                "Antigravity Enabled".into(),
                crate::config::AcpProvider::Antigravity,
            )
            .encode()?,
        )?;
        let mut template_disabled = crate::config::AcpServiceDefinition::template(
            "template-disabled".into(),
            "Antigravity Disabled".into(),
            crate::config::AcpProvider::Antigravity,
        );
        template_disabled.enabled = false;
        std::fs::write(
            definitions.join("template-disabled.toml"),
            template_disabled.encode()?,
        )?;
        let generic_enabled = crate::config::AcpServiceDefinition {
            billing_policy: Some(crate::BillingPolicy::NoCharge),
            id: "generic-enabled".into(),
            display_name: "agy".into(),
            enabled: true,
            launch: crate::config::AcpLaunch::Command {
                command: "missing-acp-command".into(),
                args: vec!["acp".into()],
            },
            env: Default::default(),
        };
        std::fs::write(
            definitions.join("generic-enabled.toml"),
            generic_enabled.encode()?,
        )?;
        for (id, command, args) in [
            ("agy-command", "agy", vec!["acp"]),
            (
                "agy-server-command",
                "agy_acp_server.exe",
                vec!["--arbitrary"],
            ),
        ] {
            let definition = crate::config::AcpServiceDefinition {
                billing_policy: None,
                id: id.into(),
                display_name: id.into(),
                enabled: false,
                launch: crate::config::AcpLaunch::Command {
                    command: command.into(),
                    args: args.into_iter().map(str::to_owned).collect(),
                },
                env: Default::default(),
            };
            std::fs::write(definitions.join(format!("{id}.toml")), definition.encode()?)?;
        }
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(home.path().to_owned()),
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        let AccountDomainFrame::Summaries { accounts, .. } = runtime
            .accounts()
            .read_domain(&AccountObservationTarget::Summaries)?
        else {
            panic!("expected summaries");
        };
        let generic = accounts
            .iter()
            .find(|account| {
                account.identity
                    == AccountIdentity::Acp {
                        account_id: "generic-enabled".into(),
                    }
            })
            .expect("generic ACP summary");
        assert_eq!(generic.billing_kind, Some(crate::BillingKind::NoCharge));
        assert_eq!(generic.billing_policy, Some(crate::BillingPolicy::NoCharge));
        assert_eq!(
            generic.billing_policy_override,
            Some(crate::BillingPolicy::NoCharge)
        );
        let automatic = accounts
            .iter()
            .find(|account| {
                account.identity
                    == AccountIdentity::Acp {
                        account_id: "template-enabled".into(),
                    }
            })
            .expect("automatic ACP summary");
        assert_eq!(automatic.billing_kind, Some(crate::BillingKind::Unknown));
        assert_eq!(
            automatic.billing_policy,
            Some(crate::BillingPolicy::Unknown)
        );
        assert_eq!(automatic.billing_policy_override, None);
        let query_usage_for = |id: &str| {
            accounts
                .iter()
                .find(|account| {
                    account.identity
                        == AccountIdentity::Acp {
                            account_id: id.into(),
                        }
                })
                .unwrap_or_else(|| panic!("missing summary for {id}"))
                .capabilities
                .query_usage
        };
        let brand_key_for = |id: &str| {
            accounts
                .iter()
                .find(|account| {
                    account.identity
                        == AccountIdentity::Acp {
                            account_id: id.into(),
                        }
                })
                .unwrap_or_else(|| panic!("missing summary for {id}"))
                .brand_key
                .clone()
        };
        assert!(query_usage_for("template-enabled"));
        assert!(!query_usage_for("template-disabled"));
        assert!(!query_usage_for("generic-enabled"));
        assert_eq!(
            brand_key_for("template-enabled").as_deref(),
            Some("antigravity")
        );
        assert_eq!(
            brand_key_for("template-disabled").as_deref(),
            Some("antigravity")
        );
        assert_eq!(brand_key_for("generic-enabled"), None);
        assert_eq!(brand_key_for("agy-command").as_deref(), Some("antigravity"));
        assert_eq!(
            brand_key_for("agy-server-command").as_deref(),
            Some("antigravity")
        );
        runtime.shutdown_runtime().await?;
        Ok(())
    }
}
