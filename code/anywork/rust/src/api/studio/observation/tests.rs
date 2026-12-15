use std::time::Duration;

use anyhow::{Context, Result, ensure};
use pl_lifecycle::ScopeOwner;
use pl_provider_fixture::{ReplyStage, responses_text_chunks};
use tokio::time::timeout;

use super::factory::{BridgeObservationFactory, tests::Environment};
use super::types::{BridgeObservationStamp, BridgeObservationValue as Value};
use super::{BridgeObservationFrame as Frame, BridgeObservationHandle, BridgeObservationRequest};
use crate::api::studio::{
    statistics::types::agent::{BridgeAgentKey, BridgeTokenSpeedSource},
    types::{
        BridgeErrorCode, BridgeMcpScope, BridgeProjectDirectoryState, BridgeRecoveryStateSnapshot,
    },
};

#[tokio::test]
async fn token_speed_reads_the_real_agent_and_delivers_a_provider_update() -> Result<()> {
    let stage = ReplyStage::new();
    let frames = responses_text_chunks(
        &["first output ", "and more"],
        "observation-speed-update",
        "bridge-chat-fixture",
    );
    let env =
        Environment::with_pending_initial(stage.gated(frames[..3].to_vec(), frames[3..].to_vec()))
            .await?;
    let result = timeout(Duration::from_secs(10), async {
        let scope = ScopeOwner::new("bridge", tokio::runtime::Handle::current());
        let factory = BridgeObservationFactory::new(env.runtime.clone(), scope.handle());
        let meta = env.runtime.observe_thread(env.thread_id.clone())?;
        let frame = meta.next().await;
        meta.close().await?;
        let row = frame?.and_then(|frame| frame.row).context("root agent")?;
        let key = BridgeAgentKey {
            session_id: row.session_id,
            agent_id: row.agent_id,
        };
        let invalid = factory
            .open_observation(BridgeObservationRequest::TokenSpeed(BridgeAgentKey {
                agent_id: " ".into(),
                ..key.clone()
            }))
            .await;
        ensure!(matches!(invalid, Err(error) if error.code == BridgeErrorCode::InvalidArgument));

        let owner = env
            .runtime
            .statistics()
            .query_agent(key.clone().try_into()?)
            .await?;
        let handle = factory
            .open_observation(BridgeObservationRequest::TokenSpeed(key.clone()))
            .await?;
        let Frame::Snapshot {
            stamp: baseline,
            value,
        } = handle.next().await?
        else {
            anyhow::bail!("expected the agent's initial TokenSpeed snapshot");
        };
        let Value::TokenSpeed(before) = *value else {
            anyhow::bail!("expected TokenSpeed, got {value:?}");
        };
        ensure!(baseline.owner_epoch == owner.owner_epoch);
        ensure!(
            baseline.resource_key
                == serde_json::json!(["statistics.token_speed.v1", &key.session_id, &key.agent_id])
                    .to_string()
        );
        ensure!(before.source == BridgeTokenSpeedSource::Unavailable);
        ensure!(before.tokens_per_second.is_none());

        stage.wait_reached().await;
        stage.release();
        loop {
            let Frame::Snapshot { stamp, value } = handle.next().await? else {
                anyhow::bail!("expected a TokenSpeed update");
            };
            let Value::TokenSpeed(after) = *value else {
                anyhow::bail!("expected TokenSpeed, got {value:?}");
            };
            ensure!(stamp.revision > baseline.revision);
            ensure!(
                stamp.resource_key == baseline.resource_key
                    && stamp.owner_epoch == baseline.owner_epoch
            );
            if after.source == BridgeTokenSpeedSource::LastCompleted {
                ensure!(after.tokens_per_second.is_some_and(|rate| rate > 0.0));
                break;
            }
        }
        handle.close().await?;
        ensure!(scope.wait_closed().await.is_clean());
        Ok(())
    })
    .await
    .context("TokenSpeed scenario exceeded its test budget")
    .and_then(|result| result);
    stage.release();
    env.finish(result).await
}

#[tokio::test]
async fn project_directory_delivers_the_owner_snapshot_and_update() -> Result<()> {
    let env = Environment::new().await?;
    let result = timeout(Duration::from_secs(10), async {
        let scope = ScopeOwner::new("bridge", tokio::runtime::Handle::current());
        let factory = BridgeObservationFactory::new(env.runtime.clone(), scope.handle());
        let handle = factory
            .open_observation(BridgeObservationRequest::ProjectDirectory)
            .await?;
        let Frame::Snapshot {
            stamp: baseline,
            value,
        } = handle.next().await?
        else {
            anyhow::bail!("expected the project directory baseline");
        };
        ensure!(matches!(
            *value,
            Value::ProjectDirectory(BridgeProjectDirectoryState::Ready { .. })
        ));
        ensure!(baseline.resource_key == r#"["studio.project_directory.v1"]"#);
        ensure!(!baseline.owner_epoch.is_empty());

        let workspace = tempfile::tempdir()?;
        let project = env.runtime.open_project(workspace.path()).await?;
        let Frame::Snapshot { stamp, value } = handle.next().await? else {
            anyhow::bail!("expected the updated project directory");
        };
        let Value::ProjectDirectory(BridgeProjectDirectoryState::Ready { resource, value }) =
            *value
        else {
            anyhow::bail!("expected a ready ProjectDirectory, got {value:?}");
        };
        ensure!(stamp.revision == resource.revision);
        ensure!(stamp.revision > baseline.revision);
        ensure!(stamp.resource_key == baseline.resource_key);
        ensure!(stamp.owner_epoch == baseline.owner_epoch);
        ensure!(value.projects.iter().any(|entry| entry.id == project.id));
        handle.close().await?;
        ensure!(scope.wait_closed().await.is_clean());
        Ok(())
    })
    .await
    .context("ProjectDirectory scenario exceeded its test budget")
    .and_then(|result| result);
    env.finish(result).await
}

#[tokio::test]
async fn scoped_observations_reject_blank_keys() -> Result<()> {
    let env = Environment::new().await?;
    let result = async {
        let scope = ScopeOwner::new("bridge", tokio::runtime::Handle::current());
        let factory = BridgeObservationFactory::new(env.runtime.clone(), scope.handle());
        for request in [
            BridgeObservationRequest::McpCatalog {
                scope: BridgeMcpScope::Ssh {
                    ssh_alias: " \t".into(),
                },
            },
            BridgeObservationRequest::SessionCosts {
                session_id: " \t".into(),
            },
        ] {
            let invalid = factory.open_observation(request).await;
            ensure!(
                matches!(invalid, Err(error) if error.code == BridgeErrorCode::InvalidArgument)
            );
        }
        ensure!(scope.wait_closed().await.is_clean());
        Ok(())
    }
    .await;
    env.finish(result).await
}

async fn ready_recovery(handle: &BridgeObservationHandle) -> Result<BridgeObservationStamp> {
    loop {
        match handle.next().await? {
            Frame::Snapshot { stamp, value } => match *value {
                Value::RecoveryState(BridgeRecoveryStateSnapshot::Ready { resource, value }) => {
                    ensure!(value.issues.is_empty());
                    ensure!(stamp.revision == resource.revision);
                    return Ok(stamp);
                }
                Value::RecoveryState(
                    BridgeRecoveryStateSnapshot::Loading(_)
                    | BridgeRecoveryStateSnapshot::Refreshing { .. },
                ) => {}
                value => anyhow::bail!("expected recovery to become ready, got {value:?}"),
            },
            frame => anyhow::bail!("expected recovery to become ready, got {frame:?}"),
        }
    }
}

#[tokio::test]
async fn recovery_reads_retry_updates_and_close_joins_a_pending_next() -> Result<()> {
    let env = Environment::new().await?;
    let result = timeout(Duration::from_secs(10), async {
        let scope = ScopeOwner::new("bridge", tokio::runtime::Handle::current());
        let factory = BridgeObservationFactory::new(env.runtime.clone(), scope.handle());
        let handle = factory
            .open_observation(BridgeObservationRequest::RecoveryState)
            .await?;
        let baseline = ready_recovery(&handle).await?;
        ensure!(baseline.resource_key == r#"["recovery.state.v1"]"#);
        ensure!(!baseline.owner_epoch.is_empty());

        env.runtime.retry_recovery().await?;
        let updated = ready_recovery(&handle).await?;
        ensure!(updated.revision > baseline.revision);
        ensure!(updated.owner_epoch == baseline.owner_epoch);
        ensure!(updated.resource_key == baseline.resource_key);

        let mut pending = Box::pin(handle.next());
        ensure!(futures::poll!(&mut pending).is_pending());
        ensure!(handle.next().await.unwrap_err().code == BridgeErrorCode::Busy);
        // Do not await the read before actually starting close.
        let (frame, closed) = tokio::join!(pending, handle.close());
        ensure!(matches!(frame?, Frame::Closed));
        closed?;
        ensure!(matches!(handle.next().await?, Frame::Closed));
        ensure!(scope.wait_closed().await.is_clean());
        Ok(())
    })
    .await
    .context("RecoveryState scenario exceeded its test budget")
    .and_then(|result| result);
    env.finish(result).await
}

#[test]
fn session_costs_observation_keeps_root_identity_and_ledger_revision_separate() -> Result<()> {
    use pl_studio_runtime::{SessionCostsFrame, SessionCostsSnapshot, SessionId};

    let frame = super::source::session_costs_frame(SessionCostsFrame::Snapshot {
        owner_epoch: "owner".into(),
        revision: 7,
        value: Box::new(SessionCostsSnapshot {
            session_id: SessionId::new("session")?,
            root_agent_id: "agent".into(),
            root_thread_id: "thread".into(),
            archived: true,
            ledger_revision: u64::MAX,
            statistics_pending: true,
            global_writer_statistics_gap: true,
            cost: None,
        }),
    });
    let Frame::Snapshot { stamp, value } = frame else {
        anyhow::bail!("expected SessionCosts snapshot");
    };
    assert_eq!(stamp.revision, 7);
    let Value::SessionCosts(value) = *value else {
        anyhow::bail!("expected SessionCosts value");
    };
    assert_eq!(
        *value,
        crate::api::studio::types::BridgeSessionCostsSnapshot {
            session_id: "session".into(),
            root_agent_id: "agent".into(),
            root_thread_id: "thread".into(),
            archived: true,
            ledger_revision: u64::MAX,
            statistics_pending: true,
            global_writer_statistics_gap: true,
            cost: None,
        }
    );
    Ok(())
}

#[tokio::test]
async fn session_costs_observation_distinguishes_unknown_from_deleted() -> Result<()> {
    let env = Environment::new().await?;
    let result = timeout(Duration::from_secs(10), async {
        let scope = ScopeOwner::new("bridge", tokio::runtime::Handle::current());
        let factory = BridgeObservationFactory::new(env.runtime.clone(), scope.handle());
        let unknown = factory
            .open_observation(BridgeObservationRequest::SessionCosts {
                session_id: "unknown-session".into(),
            })
            .await?;
        ensure!(unknown.next().await.unwrap_err().code == BridgeErrorCode::NotFound);
        unknown.close().await?;

        let meta = env.runtime.observe_thread(env.thread_id.clone())?;
        let row = meta
            .next()
            .await?
            .and_then(|frame| frame.row)
            .context("root agent")?;
        meta.close().await?;
        let handle = factory
            .open_observation(BridgeObservationRequest::SessionCosts {
                session_id: row.session_id.clone(),
            })
            .await?;
        ensure!(matches!(handle.next().await?, Frame::Snapshot { .. }));
        env.runtime
            .delete_thread("delete-observed-session".into(), env.thread_id.clone())
            .await?
            .context("deleted root")?;
        assert_eq!(
            handle.next().await?,
            Frame::Deleted {
                resource_key: serde_json::json!(["studio.session_costs.v1", row.session_id])
                    .to_string(),
                owner_epoch: env.runtime.owner_epoch().to_owned(),
                revision: None,
            }
        );
        ensure!(matches!(handle.next().await?, Frame::Closed));
        handle.close().await?;
        ensure!(scope.wait_closed().await.is_clean());
        Ok(())
    })
    .await
    .context("SessionCosts scenario exceeded its test budget")
    .and_then(|result| result);
    env.finish(result).await
}
