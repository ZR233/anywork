#[path = "support/config.rs"]
mod config;

use anyhow::{Context, Result};
use pl_studio_runtime::{
    AccountAuthenticationIntent, AccountDomainFrame, AccountId, AccountIdentity,
    AccountObservationTarget, AccountSecretUpdate, AccountTextPatch, AccountUsageObservation,
    AccountUsagePhase, ConfigPaths, PatchAccountRequest, SkillSearchOptions, StudioConfig,
    StudioHostKind, StudioRuntime, StudioRuntimeOptions,
};

#[tokio::test]
async fn minimax_template_catalog_and_account_refresh_share_effective_endpoint_rules() -> Result<()>
{
    let home = tempfile::tempdir()?;
    let template_ids = [
        "minimax",
        "minimax-cn",
        "minimax-m-plan",
        "minimax-cn-m-plan",
    ];
    let registry = pl_model::config::builtin_account_catalog()?;
    let mut config = StudioConfig::default_config()?;
    for template_id in template_ids {
        let template = registry
            .templates
            .iter()
            .find(|template| template.id.as_str() == template_id)
            .with_context(|| format!("missing {template_id} template"))?;
        config.models.accounts.insert(
            AccountId::new(format!("usage-{template_id}"))?,
            template.account.clone(),
        );
    }
    // No developer environment keys can enter the fixture, even for the
    // initial default account or after restoring the MiniMax endpoint.
    for account in config.models.accounts.values_mut() {
        account.bearer_token_env = None;
    }
    let paths = ConfigPaths::from_config_dir(home.path());
    config::config_store(paths.clone()).save(&config)?;
    let persisted: toml::Value = toml::from_str(&std::fs::read_to_string(paths.config_file())?)?;
    assert_eq!(
        persisted["schema_version"].as_integer(),
        Some(i64::from(config.schema_version))
    );
    let current = config::config_store(paths).load()?;
    for template_id in template_ids {
        let id = AccountId::new(format!("usage-{template_id}"))?;
        assert_eq!(
            persisted["models"]["accounts"][id.as_str()]["protocol"].as_str(),
            Some("minimax")
        );
        let account = &current.models.accounts[&id];
        assert_eq!(account.protocol.as_str(), "minimax");
        assert_eq!(
            account.template_id().map(|id| id.as_str()),
            Some(template_id)
        );
    }

    // Use the actual local runtime and commands but no system credential store or user home.
    let runtime = Box::pin(StudioRuntime::initialize(StudioRuntimeOptions {
        studio_home: Some(home.path().to_owned()),
        host: StudioHostKind::Test,
        skill_search: SkillSearchOptions {
            include_default_user_dir: false,
            additional_dirs: Vec::new(),
        },
        ..StudioRuntimeOptions::desktop()
    }))
    .await?;

    let catalog = runtime.accounts().load_catalog()?;
    for template_id in template_ids {
        let template = catalog
            .templates
            .iter()
            .find(|template| template.id.as_str() == template_id)
            .with_context(|| format!("missing {template_id} template"))?;
        assert_eq!(template.supports_usage_query, Some(true), "{template_id}");
        let account_id = format!("usage-{template_id}");
        let revision = capability(&runtime, &account_id, true)?;
        runtime.accounts().check_usage(&account_id).await?;
        assert_observed(
            &runtime,
            &account_id,
            revision,
            AccountUsagePhase::MissingCredential,
        )?;
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let gateway = format!("http://{}/v1", listener.local_addr()?);
    let account_id = "usage-minimax-m-plan";
    let mut revision = capability(&runtime, account_id, true)?;
    for (operation, base_url, supported) in [
        ("switch-to-gateway", gateway.as_str(), false),
        ("switch-to-other-region", "https://api.minimax.cn/v1", false),
        (
            "restore-official-region",
            "https://api.minimax.io/v1/",
            true,
        ),
    ] {
        runtime
            .accounts()
            .patch(PatchAccountRequest {
                enabled: None,
                operation_id: operation.into(),
                expected_revision: runtime.settings().read()?.config.revision,
                account_id: account_id.into(),
                authentication: AccountAuthenticationIntent::Keep,
                remote_compaction_policy: None,
                response_idle_timeout_secs: Default::default(),
                name: Default::default(),
                base_url: AccountTextPatch::Set {
                    value: base_url.into(),
                },
                template_id: Default::default(),
                protocol: Default::default(),
                secret: if supported {
                    AccountSecretUpdate::Clear
                } else {
                    AccountSecretUpdate::Replace {
                        value: "sk-cp-usage-fixture".into(),
                    }
                },
                custom_models: Default::default(),
            })
            .await?;
        let next = capability(&runtime, account_id, supported)?;
        assert_ne!(next, revision, "{operation}");
        revision = next;
        assert_observed(&runtime, account_id, revision, AccountUsagePhase::Unchecked)?;
        runtime.accounts().check_usage(account_id).await?;
        assert_observed(
            &runtime,
            account_id,
            revision,
            if supported {
                AccountUsagePhase::MissingCredential
            } else {
                AccountUsagePhase::Unsupported
            },
        )?;
    }
    let touched_gateway =
        std::future::poll_fn(|cx| std::task::Poll::Ready(listener.poll_accept(cx).is_ready()))
            .await;
    assert!(!touched_gateway);
    runtime.shutdown_runtime().await?;
    Ok(())
}

fn capability(runtime: &StudioRuntime, account_id: &str, expected: bool) -> Result<u64> {
    let AccountDomainFrame::Summaries { accounts, .. } = runtime
        .accounts()
        .read_domain(&AccountObservationTarget::Summaries)?
    else {
        panic!("expected account summaries");
    };
    let account = accounts
        .iter()
        .find(|row| {
            row.identity
                == (AccountIdentity::Native {
                    account_id: account_id.into(),
                })
        })
        .context("missing native account summary")?;
    assert_eq!(account.capabilities.query_usage, expected, "{account_id}");
    account
        .usage_query_revision
        .context("missing query revision")
}

fn assert_observed(
    runtime: &StudioRuntime,
    account_id: &str,
    revision: u64,
    phase: AccountUsagePhase,
) -> Result<()> {
    let AccountDomainFrame::Usage { accounts, .. } = runtime
        .accounts()
        .read_domain(&AccountObservationTarget::Usage)?
    else {
        panic!("expected account usage snapshot");
    };
    let observation: &AccountUsageObservation = accounts
        .iter()
        .find(|row| row.account_id == account_id)
        .context("missing account usage observation")?;
    assert_eq!(observation.query_revision, revision, "{account_id}");
    assert_eq!(observation.phase, phase, "{account_id}");
    assert!(observation.last_good.is_none());
    assert!(observation.failure.is_none());
    Ok(())
}
