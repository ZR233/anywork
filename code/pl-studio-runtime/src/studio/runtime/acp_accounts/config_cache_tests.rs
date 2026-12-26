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
            owner.delegation_model_choices(account, false),
            owner.delegation_model_choices(account, false),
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
    let restored = timeout(
        Duration::from_secs(15),
        owner.delegation_model_choices(account, false),
    )
    .await??;
    assert!(restored.is_empty());
    assert_eq!(fs::read_to_string(&probe_calls)?, original_calls);
    restarted.shutdown_runtime().await?;

    // Refresh is the first cache call in this runtime: restoring the still
    // valid disk observation must not satisfy the explicit refresh.
    let restarted = restart(&fixture).await?;
    let owner = &restarted.accounts.acp_accounts;
    let refreshed = timeout(
        Duration::from_secs(15),
        owner.delegation_model_choices(account, true),
    )
    .await??;
    assert!(refreshed.is_empty());
    assert_eq!(fs::read_to_string(&probe_calls)?, original_calls.repeat(2));
    let refreshed_document: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_ne!(
        refreshed_document["configuration"]["observation"]["observationId"],
        persisted["configuration"]["observation"]["observationId"]
    );
    let revision = owner
        .read_state()
        .accounts
        .into_iter()
        .find(|entry| entry.account_id == account)
        .expect("fixture account")
        .connection_revision;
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
        owner.delegation_model_choices(account, false),
    )
    .await??;
    assert!(still_current.is_empty());
    assert_eq!(fs::read_to_string(&probe_calls)?, original_calls.repeat(2));
    owner
        .expire_initial_configuration(account, revision, observation)
        .await;
    let reobserved = timeout(
        Duration::from_secs(15),
        owner.delegation_model_choices(account, false),
    )
    .await??;
    assert!(reobserved.is_empty());
    assert_eq!(fs::read_to_string(&probe_calls)?, original_calls.repeat(3));
    restarted.shutdown_runtime().await?;
    Ok(())
}
