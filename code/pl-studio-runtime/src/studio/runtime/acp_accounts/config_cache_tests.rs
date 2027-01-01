use std::{fs, time::Duration};

use anyhow::Result;
use tokio::time::timeout;

use crate::acp_transport_fixture::AcpTransportFixture;
use crate::{StudioHostKind, StudioRuntime, StudioRuntimeOptions};

async fn restart(fixture: &AcpTransportFixture) -> Result<StudioRuntime> {
    Ok(StudioRuntime::initialize(StudioRuntimeOptions {
        studio_home: Some(fixture.home.path().join("studio")),
        host: StudioHostKind::Test,
        host_mcp_source: crate::HostMcpSource::External,
        ..StudioRuntimeOptions::desktop()
    })
    .await?)
}

#[tokio::test]
async fn delegation_model_cache_shares_probe_and_survives_normal_configuration_expiry() -> Result<()>
{
    let fixture = AcpTransportFixture::new("probe-empty").await?;
    let account = "business-peer";
    let owner = &fixture.runtime.accounts.acp_accounts;
    let path = fixture
        .runtime
        .store
        .product()
        .paths()
        .acp_config_cache_file(account)?;
    let probe_calls = fixture.home.path().join("probe-calls");
    assert!(
        !probe_calls.exists(),
        "startup did not open a probe session"
    );
    let result = timeout(Duration::from_secs(15), async {
        tokio::try_join!(
            owner.delegation_model_choices(account, fixture.revision, false),
            owner.delegation_model_choices(account, fixture.revision, false),
        )
    })
    .await??;
    assert!(
        result.0.is_empty() && result.1.is_empty(),
        "no model was declared"
    );
    let original_calls = fs::read_to_string(&probe_calls)?;
    assert_eq!(
        original_calls.lines().collect::<Vec<_>>(),
        ["session/new", "session/close"],
        "inspect one private session, without prompt or permissions"
    );
    fixture.runtime.shutdown_runtime().await?;

    let mut persisted: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(
        persisted["configuration"]["observation"]["legacyAvailableModels"],
        serde_json::json!([]),
    );
    persisted["configuration"]["observation"]["snapshot"]["fetchedAt"] =
        (crate::studio::unix_seconds() - 2 * 24 * 60 * 60).into();
    fs::write(&path, serde_json::to_vec(&persisted)?)?;
    let restarted = restart(&fixture).await?;
    let owner = &restarted.accounts.acp_accounts;
    let revision = account_revision(owner, account);
    let restored = timeout(
        Duration::from_secs(15),
        owner.delegation_model_choices(account, revision, false),
    )
    .await??;
    assert!(restored.is_empty());
    assert_eq!(fs::read_to_string(&probe_calls)?, original_calls);
    restarted.shutdown_runtime().await?;

    // Refresh is the first cache call in this runtime: restoring the still
    // valid disk observation must not satisfy the explicit refresh.
    let restarted = restart(&fixture).await?;
    let owner = &restarted.accounts.acp_accounts;
    let revision = account_revision(owner, account);
    let refreshed = timeout(
        Duration::from_secs(15),
        owner.delegation_model_choices(account, revision, true),
    )
    .await??;
    assert!(refreshed.is_empty());
    assert_eq!(fs::read_to_string(&probe_calls)?, original_calls.repeat(2));
    let refreshed_document: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_ne!(
        refreshed_document["configuration"]["observation"]["observationId"],
        persisted["configuration"]["observation"]["observationId"]
    );
    let (observation, _) = owner
        .configuration_observation(account, revision)
        .await?
        .expect("live model observation");
    let old_observation =
        serde_json::from_value(persisted["configuration"]["observation"]["observationId"].clone())?;
    owner
        .expire_initial_configuration(account, revision, old_observation)
        .await;
    let still_current = timeout(
        Duration::from_secs(15),
        owner.delegation_model_choices(account, revision, false),
    )
    .await??;
    assert!(still_current.is_empty());
    assert_eq!(fs::read_to_string(&probe_calls)?, original_calls.repeat(2));
    owner
        .expire_initial_configuration(account, revision, observation)
        .await;
    let reobserved = timeout(
        Duration::from_secs(15),
        owner.delegation_model_choices(account, revision, false),
    )
    .await??;
    assert!(reobserved.is_empty());
    assert_eq!(fs::read_to_string(&probe_calls)?, original_calls.repeat(3));
    restarted.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn named_model_refresh_does_not_block_or_replace_another_accounts_choices() -> Result<()> {
    let fixture = AcpTransportFixture::new("delegation-model").await?;
    let runtime = &fixture.runtime;
    let owner = &runtime.accounts.acp_accounts;
    let result = async {
        let warm = timeout(
            Duration::from_secs(15),
            owner.delegation_model_choices("business-peer", fixture.revision, false),
        )
        .await??;

        // Reuse the same peer program and runtime. The second account has its
        // own protocol logs and holds initialize until the exact read finishes.
        let other_root = fixture.home.path().join("other-peer");
        fs::create_dir(&other_root)?;
        fs::write(other_root.join("mode"), "initialize-hold")?;
        let config = &runtime.config_runtime;
        let mut definition = config.read_acp_definitions().definitions["business-peer"]
            .definition
            .clone();
        definition.id = "other-peer".into();
        definition.display_name = "Other peer".into();
        definition.env.insert(
            "ACP_FIXTURE_ROOT".into(),
            other_root.to_string_lossy().into_owned(),
        );
        config.save_acp_definition(&definition, None)?;
        let revision = account_revision(owner, "other-peer");
        let mut updates = owner.subscribe_state();
        let exact_read = async {
            loop {
                updates.borrow_and_update();
                if owner.read_state().accounts.into_iter().any(|account| {
                    account.account_id == "other-peer"
                        && account.active_operation.is_some_and(|operation| {
                            operation.connection_revision == revision
                                && operation.action == crate::AcpAuthAction::Check
                        })
                }) {
                    break;
                }
                updates.changed().await?;
            }
            let choices = owner
                .delegation_model_choices("business-peer", fixture.revision, false)
                .await?;
            fs::write(other_root.join("mode"), "delegation-model-no-effort")?;
            fs::write(other_root.join("release-init"), "continue")?;
            Ok::<_, anyhow::Error>(choices)
        };
        let (refreshed, read_during_refresh) = timeout(Duration::from_secs(15), async {
            tokio::try_join!(
                owner.delegation_model_choices("other-peer", revision, true),
                exact_read,
            )
        })
        .await??;
        Ok::<_, anyhow::Error>((warm, read_during_refresh, refreshed, revision, other_root))
    }
    .await;
    let cleanup = runtime.shutdown_runtime().await;
    let (warm, read_during_refresh, refreshed, revision, other_root) = result?;
    cleanup?;

    anyhow::ensure!(warm.iter().any(|choice| {
        choice.model_id == "gemini-helium" && choice.reasoning_efforts == ["shallow", "deep"]
    }));
    assert_eq!(
        read_during_refresh, warm,
        "the exact read must keep its original account's observation and effort"
    );
    assert_eq!(
        refreshed
            .iter()
            .map(|choice| choice.model_id.as_str())
            .collect::<Vec<_>>(),
        ["gemini-helium", "alternate"],
    );
    assert!(refreshed.iter().all(|choice| {
        choice.connection_revision == revision && choice.reasoning_efforts.is_empty()
    }));
    for root in [fixture.home.path(), &other_root] {
        assert_eq!(
            fs::read_to_string(root.join("probe-calls"))?,
            "session/new\nsession/close\n",
            "each account owns exactly one probe: {}",
            root.display(),
        );
    }
    Ok(())
}

fn account_revision(owner: &super::AcpAccountRuntime, account: &str) -> u64 {
    owner
        .read_state()
        .accounts
        .into_iter()
        .find(|entry| entry.account_id == account)
        .expect("fixture account")
        .connection_revision
}
