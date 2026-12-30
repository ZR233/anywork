//! Explicit restart uses the real account owner and isolated stdio peer; no provider credentials.

use std::sync::Arc;

use anyhow::Result;

use super::test_support::{request_fixture_configuration, wait_account_state, wait_retired};
use crate::acp_transport_fixture::AcpTransportFixture as Fixture;
use crate::{
    AcpAuthAction, AcpAuthFailureCode, AcpAuthState, AcpConnectionState, CancelAcpAuthRequest,
    ContinueAcpAuthRequest, RemoveAcpAccountRequest, StartAcpAuthRequest, StudioError,
    StudioErrorCode,
};

#[tokio::test]
async fn restart_reclaims_idle_process_once_without_changing_configuration_or_replaying()
-> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let result: Result<()> = async {
        request_fixture_configuration(&fixture.runtime).await?;
        let account = idle(&fixture).await;
        let before = fixture.runtime.settings().read()?.config.revision;
        let entry = definition(&fixture);
        let old = fixture
            .runtime
            .accounts
            .acp_accounts
            .connection(&entry.definition)?;
        let weak = Arc::downgrade(&old);
        let pid = fixture.pid("pid")?;
        let probes = lines(&fixture, "probe-calls", "session/new")?;
        let request = restart("restart-idle", account.connection_revision);
        let accepted = fixture
            .runtime
            .accounts
            .acp_accounts
            .start(request.clone())?;
        assert!(accepted.changed);
        let active = accepted.snapshot.accounts[0]
            .active_operation
            .as_ref()
            .unwrap();
        assert_eq!(active.action, AcpAuthAction::Restart);
        assert_eq!(active.operation_id, request.operation_id);
        assert!(old.is_closing(), "admission seals before returning");
        assert!(
            !old.has_pending_upgrade(),
            "restart is not an installation upgrade"
        );
        assert!(
            !fixture
                .runtime
                .accounts
                .acp_accounts
                .start(request.clone())?
                .changed
        );
        let busy = fixture
            .runtime
            .accounts
            .acp_accounts
            .start(StartAcpAuthRequest {
                operation_id: "second-restart".into(),
                ..request.clone()
            })
            .err()
            .expect("different restart cannot steal the owner");
        let busy = busy.downcast_ref::<StudioError>().unwrap();
        assert_eq!(busy.code, StudioErrorCode::Busy);
        assert!(busy.message.contains("取消原操作"));
        let details: crate::AcpAuthBusyRejection =
            serde_json::from_value(busy.details.as_deref().unwrap().clone())?;
        assert_eq!(
            details.acp_auth_busy.active_operation.action,
            AcpAuthAction::Restart
        );
        let mut conflicting = request.clone();
        conflicting.action = AcpAuthAction::Check;
        assert_code(
            fixture
                .runtime
                .accounts
                .acp_accounts
                .start(conflicting)
                .err()
                .unwrap(),
            StudioErrorCode::Conflict,
        );
        drop(old);
        let done = idle(&fixture).await;
        assert!(matches!(done.state, AcpAuthState::Verified { .. }));
        assert_eq!(done.connection_revision, account.connection_revision);
        assert_eq!(fixture.runtime.settings().read()?.config.revision, before);
        wait_retired(&fixture.runtime, &weak).await;
        assert_ne!(fixture.pid("pid")?, pid);
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        assert_eq!(lines(&fixture, "spawns", "")?, 2);
        assert_eq!(lines(&fixture, "probe-calls", "session/new")?, probes + 1);
        assert_eq!(lines(&fixture, "calls", "session/prompt")?, 0);
        assert!(
            !fixture
                .runtime
                .accounts
                .acp_accounts
                .start(request)?
                .changed
        );
        assert_eq!(lines(&fixture, "spawns", "")?, 2);
        Ok(())
    }
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result?;
    shutdown.map(|_| ())
}

#[tokio::test]
async fn restart_without_an_instance_runs_one_generic_check() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let result: Result<()> = async {
        assert_eq!(lines(&fixture, "spawns", "")?, 0);
        let request = restart("restart-new", fixture.revision);
        let owner = fixture.runtime.accounts.acp_accounts.clone();
        let second = owner.clone();
        let second_request = request.clone();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let second_barrier = barrier.clone();
        let handle = tokio::runtime::Handle::current();
        let second_handle = handle.clone();
        let first = std::thread::spawn(move || {
            let _entered = handle.enter();
            barrier.wait();
            owner.start(request)
        });
        let second = std::thread::spawn(move || {
            let _entered = second_handle.enter();
            second_barrier.wait();
            second.start(second_request)
        });
        let accepted = [first.join().unwrap()?, second.join().unwrap()?];
        assert_eq!(accepted.iter().filter(|result| result.changed).count(), 1);
        let done = idle(&fixture).await;
        assert!(matches!(done.state, AcpAuthState::Verified { .. }));
        assert_eq!(lines(&fixture, "spawns", "")?, 1);
        assert_eq!(lines(&fixture, "probe-calls", "session/new")?, 1);
        assert_eq!(lines(&fixture, "calls", "session/prompt")?, 0);
        Ok(())
    }
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result?;
    shutdown.map(|_| ())
}

#[tokio::test]
async fn restart_busy_with_business_member_does_not_close_or_defer_the_live_instance() -> Result<()>
{
    let fixture = Fixture::new("replay").await?;
    let result: Result<()> = async {
        let mut session = fixture.open().await?;
        Fixture::ready(&mut session).await?;
        session.completion.wait().await?;
        let account = idle(&fixture).await;
        let old = fixture
            .runtime
            .accounts
            .acp_accounts
            .connection(&definition(&fixture).definition)?;
        let pid = fixture.pid("pid")?;
        let snapshot = fixture.runtime.accounts.acp_accounts.read_state();
        let request = restart("restart-busy", account.connection_revision);
        assert_code(
            fixture
                .runtime
                .accounts
                .acp_accounts
                .start(request.clone())
                .err()
                .unwrap(),
            StudioErrorCode::Busy,
        );
        assert_eq!(fixture.runtime.accounts.acp_accounts.read_state(), snapshot);
        assert!(!old.is_closing());
        assert!(!old.has_pending_upgrade());
        assert_eq!(fixture.pid("pid")?, pid);
        fixture.runtime.acp().close_session(session.target).await?;
        // Refused intents were not entered in the accepted ledger: the explicit retry is fresh.
        assert!(
            fixture
                .runtime
                .accounts
                .acp_accounts
                .start(request)?
                .changed
        );
        idle(&fixture).await;
        assert_ne!(fixture.pid("pid")?, pid);
        assert_eq!(lines(&fixture, "spawns", "")?, 2);
        Ok(())
    }
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result?;
    shutdown.map(|_| ())
}

#[tokio::test]
async fn cancelled_restart_reclaims_old_owner_without_publishing_or_launching_a_successor()
-> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let result: Result<()> = async {
        request_fixture_configuration(&fixture.runtime).await?;
        idle(&fixture).await;
        let pid = fixture.pid("pid")?;
        let request = restart("restart-cancel", fixture.revision);
        fixture
            .runtime
            .accounts
            .acp_accounts
            .start(request.clone())?;
        // Current-thread test: cancellation is committed before the supervisor can poll.
        fixture
            .runtime
            .accounts
            .acp_accounts
            .cancel(CancelAcpAuthRequest {
                operation_id: "cancel-restart".into(),
                account_id: request.account_id.clone(),
                target_operation_id: request.operation_id.clone(),
            })?;
        let done = wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none() && matches!(account.state, AcpAuthState::Cancelled)
        })
        .await;
        assert!(matches!(done.connection, AcpConnectionState::Stopped));
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        assert_eq!(lines(&fixture, "spawns", "")?, 1);
        assert!(
            !fixture
                .runtime
                .accounts
                .acp_accounts
                .start(request)?
                .changed
        );
        Ok(())
    }
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result?;
    shutdown.map(|_| ())
}

#[tokio::test]
async fn deleted_restart_cannot_launch_or_publish_a_late_successor() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let result: Result<()> = async {
        request_fixture_configuration(&fixture.runtime).await?;
        idle(&fixture).await;
        let pid = fixture.pid("pid")?;
        let entry = definition(&fixture);
        fixture
            .runtime
            .accounts
            .acp_accounts
            .start(restart("restart-delete", fixture.revision))?;
        let operation = fixture.runtime.accounts.acp_accounts.inner.lock().slots["business-peer"]
            .operation
            .clone()
            .unwrap();
        fixture
            .runtime
            .accounts()
            .remove_acp(RemoveAcpAccountRequest {
                operation_id: "remove-during-restart".into(),
                account_id: "business-peer".into(),
                expected_document_revision: entry.document_revision,
            })?;
        operation
            .join
            .completion()
            .unwrap()
            .join()
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        assert!(
            fixture
                .runtime
                .accounts
                .acp_accounts
                .read_state()
                .accounts
                .is_empty()
        );
        assert_eq!(lines(&fixture, "spawns", "")?, 1);
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        Ok(())
    }
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result?;
    shutdown.map(|_| ())
}

#[tokio::test]
async fn restart_preparation_failure_is_typed_and_never_downloads_or_spawns() -> Result<()> {
    let fixture = Fixture::disabled("replay").await?;
    let result: Result<()> = async {
        assert_code(
            fixture
                .runtime
                .accounts
                .acp_accounts
                .start(restart("restart-disabled", fixture.revision))
                .err()
                .unwrap(),
            StudioErrorCode::Conflict,
        );
        assert_eq!(lines(&fixture, "spawns", "")?, 0);
        let mut entry = definition(&fixture);
        entry.definition.enabled = true;
        entry.definition.launch =
            crate::config::AcpLaunch::Template(crate::config::AcpProvider::Antigravity);
        fixture
            .runtime
            .config_runtime
            .save_acp_definition(&entry.definition, Some(entry.document_revision))?;
        let revision = definition(&fixture).connection_revision;
        fixture
            .runtime
            .accounts
            .acp_accounts
            .start(restart("restart-unprepared", revision))?;
        let done = wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none()
                && matches!(account.state, AcpAuthState::Failed { .. })
        })
        .await;
        assert!(matches!(done.state, AcpAuthState::Failed { failure }
            if failure.code == AcpAuthFailureCode::PreparationRequired));
        assert_eq!(lines(&fixture, "spawns", "")?, 0);
        Ok(())
    }
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result?;
    shutdown.map(|_| ())
}

#[tokio::test]
async fn restart_new_initialize_failure_keeps_real_error_after_old_process_is_reaped() -> Result<()>
{
    let fixture = Fixture::new("replay").await?;
    let result: Result<()> = async {
        request_fixture_configuration(&fixture.runtime).await?;
        idle(&fixture).await;
        let pid = fixture.pid("pid")?;
        std::fs::write(fixture.home.path().join("mode"), "initialize-rejected")?;
        fixture
            .runtime
            .accounts
            .acp_accounts
            .start(restart("restart-rejected", fixture.revision))?;
        let failed = wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none()
                && matches!(account.state, AcpAuthState::Failed { .. })
        })
        .await;
        assert!(matches!(failed.state, AcpAuthState::Failed { failure }
            if failure.stage == crate::AcpAuthStage::Initialize
                && failure.code == AcpAuthFailureCode::Protocol));
        assert_eq!(lines(&fixture, "spawns", "")?, 2);
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        assert!(failed.usage.is_none());
        Ok(())
    }
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result?;
    shutdown.map(|_| ())
}

#[tokio::test]
async fn restart_usage_strategy_queries_once_and_continues_required_on_the_same_identity()
-> Result<()> {
    for needs_login in [false, true] {
        let fixture = Fixture::disabled(if needs_login { "auth" } else { "replay" }).await?;
        let result: Result<()> = async {
            let script = format!(
                "#!/bin/sh\nexec python3 '{}' \"$@\"\n",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/support/acp_business_peer.py"
                ),
            );
            crate::studio::runtime::acp_install::seed_synthetic_install_version(
                fixture.runtime.store.product().paths(),
                "1.5.2",
                script.as_bytes(),
            );
            let mut entry = definition(&fixture);
            entry.definition.enabled = true;
            entry.definition.launch =
                crate::config::AcpLaunch::Template(crate::config::AcpProvider::Antigravity);
            fixture
                .runtime
                .config_runtime
                .save_acp_definition(&entry.definition, Some(entry.document_revision))?;
            let revision = definition(&fixture).connection_revision;
            let request = restart("restart-usage", revision);
            fixture
                .runtime
                .accounts
                .acp_accounts
                .start(request.clone())?;
            if needs_login {
                let required = wait_account_state(&fixture.runtime, "business-peer", |account| {
                    matches!(account.state, AcpAuthState::Required { .. })
                })
                .await;
                assert_eq!(
                    required.active_operation.unwrap().action,
                    AcpAuthAction::Restart
                );
                assert_eq!(lines(&fixture, "usage-sessions", "")?, 0);
                fixture
                    .runtime
                    .accounts()
                    .continue_acp_auth(ContinueAcpAuthRequest {
                        operation_id: "continue-restart".into(),
                        account_id: request.account_id,
                        expected_connection_revision: revision,
                        target_operation_id: request.operation_id,
                        method_id: "login".into(),
                    })?;
            }
            let done = idle(&fixture).await;
            assert!(matches!(done.state, AcpAuthState::Verified { .. }));
            assert!(done.usage.is_some());
            assert_eq!(lines(&fixture, "spawns", "")?, 1);
            assert_eq!(lines(&fixture, "usage-sessions", "")?, 1);
            assert_eq!(
                lines(&fixture, "calls", "authenticate")?,
                usize::from(needs_login)
            );
            assert_eq!(
                lines(&fixture, "probe-calls", "session/new")?,
                if needs_login { 2 } else { 1 },
                "no independent Check before the single normal QueryUsage flow",
            );
            Ok(())
        }
        .await;
        let shutdown = fixture.runtime.shutdown_runtime().await;
        result?;
        shutdown?;
    }
    Ok(())
}

#[tokio::test]
async fn restart_agy_cli_queries_usage_once_after_one_authentication_probe() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::disabled("replay").await?;
    let result: Result<()> = async {
        let executable = fixture.home.path().join("agy");
        let report = serde_json::json!({
            "status": "SUCCESS",
            "command": {"name": "usage", "data": {"groups": [
                {"name": "Synthetic quota", "buckets": [
                    {"name": "Window", "remaining_fraction": 0.5}
                ]}
            ]}}
        });
        let script = format!(
            "#!/bin/sh\ncase \"$1\" in\nacp) exec python3 '{}' ;;\nusage) printf 'usage\\n' >> \"$ACP_FIXTURE_ROOT/cli-usage\"; printf '%s' '{}' ;;\n*) exit 2 ;;\nesac\n",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/acp_business_peer.py"),
            report,
        );
        std::fs::write(&executable, script)?;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))?;
        std::fs::write(fixture.home.path().join("server-version"), "1.5.22")?;
        let mut entry = definition(&fixture);
        entry.definition.enabled = true;
        entry.definition.launch = crate::config::AcpLaunch::Command {
            command: executable.to_string_lossy().into_owned(),
            args: vec!["acp".into()],
        };
        fixture.runtime.config_runtime.save_acp_definition(
            &entry.definition, Some(entry.document_revision),
        )?;
        let revision = definition(&fixture).connection_revision;
        fixture.runtime.accounts.acp_accounts.start(restart("restart-agy", revision))?;
        let done = idle(&fixture).await;
        assert!(matches!(done.state, AcpAuthState::Verified { .. }));
        assert!(matches!(done.usage, Some(crate::AcpUsageObservation {
            state: crate::AcpUsageState::Ready { .. }, ..
        })));
        assert_eq!(lines(&fixture, "spawns", "")?, 1);
        assert_eq!(lines(&fixture, "cli-usage", "usage")?, 1);
        assert_eq!(lines(&fixture, "probe-calls", "session/new")?, 1);
        assert_eq!(lines(&fixture, "calls", "session/prompt")?, 0);
        Ok(())
    }.await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result?;
    shutdown.map(|_| ())
}

async fn idle(fixture: &Fixture) -> crate::AcpAuthAccount {
    wait_account_state(&fixture.runtime, "business-peer", |account| {
        account.active_operation.is_none()
            && matches!(account.connection, AcpConnectionState::Ready)
    })
    .await
}

fn definition(fixture: &Fixture) -> crate::config::AcpDefinitionEntry {
    fixture
        .runtime
        .config_runtime
        .read_acp_definitions()
        .definitions["business-peer"]
        .clone()
}

fn lines(fixture: &Fixture, file: &str, expected: &str) -> Result<usize> {
    let text = match std::fs::read_to_string(fixture.home.path().join(file)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    Ok(text
        .lines()
        .filter(|line| expected.is_empty() || *line == expected)
        .count())
}

fn restart(id: &str, revision: u64) -> StartAcpAuthRequest {
    StartAcpAuthRequest {
        operation_id: id.into(),
        account_id: "business-peer".into(),
        expected_connection_revision: revision,
        action: AcpAuthAction::Restart,
    }
}

fn assert_code(error: anyhow::Error, code: StudioErrorCode) {
    assert_eq!(error.downcast_ref::<StudioError>().unwrap().code, code);
}
