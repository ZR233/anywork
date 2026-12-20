use super::super::test_support::{request_fixture_configuration, wait_account_state, wait_retired};
use super::*;
use crate::acp_transport_fixture::AcpTransportFixture as Fixture;
use crate::protocol::*;
use crate::studio::runtime::state_cell::{AsyncStateCell, StateCell};
use crate::{StudioHostKind, StudioRuntime, StudioRuntimeOptions};
use anyhow::{Context, Result};
use futures::FutureExt;
use std::time::Duration;

async fn with_cleanup(
    runtime: &StudioRuntime,
    work: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    let result = std::panic::AssertUnwindSafe(work).catch_unwind().await;
    let cleanup = runtime.shutdown_runtime().await.map(|_| ());
    match result {
        Ok(Ok(())) => cleanup,
        Ok(Err(error)) => match cleanup {
            Ok(()) => Err(error),
            Err(cleanup) => Err(error.context(format!("account cleanup also failed: {cleanup:#}"))),
        },
        Err(panic) => {
            if let Err(error) = cleanup {
                eprintln!("account cleanup after panic failed: {error:#}");
            }
            std::panic::resume_unwind(panic)
        }
    }
}

async fn marker(path: &std::path::Path) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while !path.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("synthetic peer reached marker");
}

// Count real anonymous image FDs, not cached Arc entries. Never read pipes, sockets,
// or unrelated files: only deleted regular files of the synthetic payload's size.
fn image_fds(payload: &[u8]) -> Result<usize> {
    let mut count = 0;
    for entry in std::fs::read_dir("/proc/self/fd")? {
        let path = entry?.path();
        let Ok(target) = std::fs::read_link(&path) else {
            continue;
        };
        if !target
            .as_os_str()
            .as_encoded_bytes()
            .ends_with(b" (deleted)")
        {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if metadata.is_file()
            && metadata.len() == payload.len() as u64
            && std::fs::read(&path).is_ok_and(|bytes| bytes == payload)
        {
            count += 1;
        }
    }
    Ok(count)
}

#[tokio::test]
async fn repair_stdio_history_reuses_one_physical_image_and_isolates_sessions() -> Result<()> {
    use sha2::{Digest, Sha256};
    let bundle = tempfile::tempdir()?;
    let target = format!("{}-unknown-linux-gnu", std::env::consts::ARCH);
    let directory = bundle.path().join(&target);
    std::fs::create_dir(&directory)?;
    // Native ELF fixture only; the synthetic peer never executes this helper.
    let mut payload = std::fs::read("/usr/bin/true")?;
    payload.extend_from_slice(bundle.path().as_os_str().as_encoded_bytes());
    let archive = directory.join("pl-studio-mcp.zst");
    std::fs::write(&archive, zstd::bulk::compress(&payload, 1)?)?;
    std::fs::write(
        directory.join("pl-studio-mcp.metadata.json"),
        serde_json::to_vec(
            &serde_json::json!({"target":target, "sha256":hex::encode(Sha256::digest(&payload))}),
        )?,
    )?;
    let fixture = Fixture::with_mcp_source(
        "mcp-stdio",
        crate::HostMcpSource::Bundled(bundle.path().into()),
    )
    .await?;
    with_cleanup(&fixture.runtime, async {
        assert_eq!(image_fds(&payload)?, 0);
        let (first, second) = tokio::join!(fixture.open(), fixture.open());
        let mut first = first?;
        let mut anchor = second?;
        let (a, b) = tokio::join!(Fixture::ready(&mut first), Fixture::ready(&mut anchor));
        a?;
        b?;
        first.completion.wait().await?;
        anchor.completion.wait().await?;
        let pid = fixture.pid("pid")?;
        let first_owner = fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(first.target.session_id.clone())?)
            .expect("first session is resident");
        let first_resources = first_owner
            .resident_acp(&first.target.thread_id)?
            .expect("first ACP member is resident");
        assert_eq!(image_fds(&payload)?, 1);
        assert!(
            fixture
                .runtime
                .acp()
                .close_session(first.target)
                .await?
                .local_complete
        );
        assert!(
            first_resources.cancellation.is_cancelled(),
            "close revokes only this member's domain qualification"
        );
        // Further sessions must reuse the prepared image even after its source disappears.
        std::fs::remove_file(archive)?;
        for _ in 0..8 {
            let mut next = fixture.open().await?;
            Fixture::ready(&mut next).await?;
            next.completion.wait().await?;
            assert_eq!(fixture.pid("pid")?, pid);
            assert_eq!(image_fds(&payload)?, 1);
            assert!(
                fixture
                    .runtime
                    .acp()
                    .close_session(next.target)
                    .await?
                    .local_complete
            );
        }
        fixture
            .runtime
            .acp()
            .prompt_session(
                anchor.target.clone(),
                vec![pl_acp::session::schema::ContentBlock::Text(
                    pl_acp::session::schema::TextContent::new("anchor still owns its tools"),
                )],
            )
            .await?;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(AcpSessionEvent::Completed { completed }) =
                    anchor.observation.as_mut().unwrap().recv().await
                {
                    assert!(completed.result.is_ok());
                    break;
                }
            }
        })
        .await?;
        let owner = fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(anchor.target.session_id.clone())?)
            .expect("anchor session is resident");
        let resources = owner
            .resident_acp(&anchor.target.thread_id)?
            .expect("anchor ACP member is resident");
        assert_eq!(resources.host_mcp_status().await["injected"], true);
        assert!(
            !resources.cancellation.is_cancelled(),
            "anchor retains its own qualification"
        );
        let paths = std::fs::read_to_string(fixture.home.path().join("stdio-helper-paths"))?;
        let paths: Vec<_> = paths.lines().collect();
        assert_eq!(paths.len(), 10);
        assert!(paths.iter().all(|path| *path == paths[0]));
        let image = PathBuf::from(paths[0]);
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("stdio-isolation"))?,
            "10"
        );
        assert!(
            fixture
                .runtime
                .acp()
                .close_session(anchor.target)
                .await?
                .local_complete
        );
        assert_eq!(
            image_fds(&payload)?,
            1,
            "closed members do not release the account image"
        );
        assert!(image.exists());
        use std::os::unix::fs::MetadataExt;
        let original_image = std::fs::metadata(&image)?;
        fixture.runtime.shutdown_runtime().await?;
        assert_eq!(image_fds(&payload)?, 0);
        // Numeric /proc FD paths can be reused by shutdown's unrelated file I/O.
        // The original anonymous inode, rather than that number, must be gone.
        assert!(
            !std::fs::metadata(&image).is_ok_and(|current| current.dev() == original_image.dev()
                && current.ino() == original_image.ino())
        );
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn repair_retirement_releases_historical_owners_without_another_open() -> Result<()> {
    // HTTP sessions must not even inspect an unavailable stdio bundle.
    let missing = tempfile::tempdir()?.path().join("not-installed");
    let fixture =
        Fixture::with_mcp_source("mcp-http", crate::HostMcpSource::Bundled(missing)).await?;
    with_cleanup(&fixture.runtime, async {
        let mut revision = fixture.revision;
        let mut previous = None;
        for generation in 0..5 {
            let mut open = fixture
                .runtime
                .acp()
                .open_session(OpenAcpSessionRequest {
                    account_id: "business-peer".into(),
                    expected_connection_revision: revision,
                    workspace_id: fixture.workspace.id.clone(),
                    thread_id: None,
                    intent: AcpOpenIntent::New,
                })
                .await?;
            Fixture::ready(&mut open).await?;
            open.completion.wait().await?;
            if let Some((pid, weak)) = previous.take() {
                assert!(
                    !std::path::Path::new(&format!("/proc/{pid}")).exists(),
                    "new readiness cannot overlap the old process"
                );
                wait_retired(&fixture.runtime, &weak).await;
            }
            let pid = fixture.pid("pid")?;
            let entry = fixture
                .runtime
                .config_runtime
                .read_acp_definitions()
                .definitions["business-peer"]
                .clone();
            let account = fixture
                .runtime
                .accounts
                .acp_accounts
                .connection(&entry.definition)?;
            let weak = Arc::downgrade(&account);
            drop(account);
            if generation == 4 {
                fixture
                    .runtime
                    .config_runtime
                    .delete_acp_definition("business-peer", entry.document_revision)?;
                // No later open, prepare or close call is allowed to do this cleanup for us.
                wait_retired(&fixture.runtime, &weak).await;
                assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
            } else {
                let mut changed = entry.definition;
                changed
                    .env
                    .insert("SYNTHETIC_GENERATION".into(), generation.to_string());
                fixture
                    .runtime
                    .config_runtime
                    .save_acp_definition(&changed, Some(entry.document_revision))?;
                revision = fixture
                    .runtime
                    .config_runtime
                    .read_acp_definitions()
                    .definitions["business-peer"]
                    .connection_revision;
                previous = Some((pid, weak));
            }
        }
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            5
        );
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("mcp-http-received"))?,
            "true"
        );
        Ok(())
    })
    .await
}

fn pending_account(
    runtime: &StudioRuntime,
) -> (Arc<AccountConnection>, tokio::sync::oneshot::Sender<()>) {
    let (_, ready) = watch::channel(None);
    let (release, blocked) = tokio::sync::oneshot::channel();
    let join = AcpTaskSlot::default();
    join.install(tokio::spawn(async move {
        let _ = blocked.await;
    }));
    let account = Arc::new(AccountConnection {
        account_id: "synthetic-retirement".into(),
        revision: 1,
        cancel: CancellationToken::new(),
        cleanup: pl_acp::auth::CleanupBudget::new(PROCESS_CLEANUP_LIMIT),
        ready,
        protocol: StateCell::new(None),
        members: StateCell::new(MemberRegistry::default()),
        mcp_source: crate::HostMcpSource::External,
        frontend: AsyncStateCell::new(Frontend::default()),
        join,
        // Deliberately announce cleanup before task return: only awaiting the original
        // JoinHandle, never these flags alone, is proof that it is safe to deregister.
        settled: AtomicBool::new(true),
        supervisor_finished: AtomicBool::new(true),
        failure: StateCell::new(None),
        initialized_at: StateCell::new(None),
        launch_now: tokio::sync::Notify::new(),
        retirement_wake: runtime.accounts.acp_accounts.inner.retirement_wake.clone(),
        issue: StateCell::new(None),
        retry: tokio::sync::Notify::new(),
        member_close_changed: tokio::sync::Notify::new(),
        installed_version: StateCell::new(None),
        pending_upgrade_version: StateCell::new(None),
    });
    (account, release)
}

#[tokio::test]
async fn repair_retirement_preserves_pending_original_join_when_waiter_is_cancelled() -> Result<()>
{
    let fixture = Fixture::new("replay").await?;
    with_cleanup(&fixture.runtime, async {
        let (account, release) = pending_account(&fixture.runtime);
        // Discard the observer only after it has waited on the original task.
        {
            let mut waiter = std::pin::pin!(account.wait());
            assert!(futures::poll!(waiter.as_mut()).is_pending());
        }
        assert!(!account.join.completion().unwrap().is_finished());
        fixture
            .runtime
            .accounts
            .acp_accounts
            .inner
            .lock()
            .retiring
            .push(account.clone());
        fixture
            .runtime
            .accounts
            .acp_accounts
            .inner
            .retirement_wake
            .notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            // Local reference + registry entry + the retirement driver's snapshot.
            while Arc::strong_count(&account) < 3 {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(
            fixture
                .runtime
                .accounts
                .acp_accounts
                .inner
                .lock()
                .retiring
                .len(),
            1,
            "even settled flags cannot discard a pending join"
        );
        let weak = Arc::downgrade(&account);
        drop(account);
        release.send(()).unwrap();
        wait_retired(&fixture.runtime, &weak).await;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn repair_retirement_errors_are_bounded_without_retaining_historical_owners() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let work = std::panic::AssertUnwindSafe(async {
        for index in 0..4 {
            let (account, release) = pending_account(&fixture.runtime);
            *account.issue.lock() = Some(format!("failure-{index}:{}", "x".repeat(8192)));
            let weak = Arc::downgrade(&account);
            fixture
                .runtime
                .accounts
                .acp_accounts
                .inner
                .lock()
                .retiring
                .push(account);
            fixture
                .runtime
                .accounts
                .acp_accounts
                .inner
                .retirement_wake
                .notify_one();
            release.send(()).unwrap();
            wait_retired(&fixture.runtime, &weak).await;
            let registry = fixture.runtime.accounts.acp_accounts.inner.lock();
            let issue = registry
                .retirement_issue
                .as_ref()
                .expect("retired failure remains observable");
            assert!(issue.chars().count() <= 2048);
            assert!(
                issue.contains(&format!("failure-{index}:")),
                "only the latest issue is retained"
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .catch_unwind()
    .await;
    // Always run real cleanup. Historical failures must remain truthful shutdown
    // failures even though no full historical owner is retained.
    let shutdown = fixture.runtime.shutdown_runtime().await;
    match work {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(result) => result?,
    }
    assert!(
        shutdown.is_err(),
        "a recorded retirement failure must prevent Clean shutdown"
    );
    assert!(
        fixture
            .runtime
            .accounts
            .acp_accounts
            .inner
            .retirement_join
            .completion()
            .unwrap()
            .try_join()
            .is_some_and(|outcome| outcome.is_ok())
    );
    Ok(())
}

#[tokio::test]
async fn acp_account_reuses_check_and_business_sessions_and_retires_configuration() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    with_cleanup(&fixture.runtime, async {
        request_fixture_configuration(&fixture.runtime).await?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none()
                && matches!(account.state, AcpAuthState::Verified { .. })
        })
        .await;
        let pid = fixture.pid("pid")?;
        let mut first = fixture.open().await?;
        Fixture::ready(&mut first).await?;
        first.completion.wait().await?;
        let mut second = fixture.open().await?;
        Fixture::ready(&mut second).await?;
        second.completion.wait().await?;
        assert_ne!(
            fixture
                .runtime
                .acp()
                .session_snapshot(first.target.clone())
                .await?
                .acp_session_id,
            fixture
                .runtime
                .acp()
                .session_snapshot(second.target.clone())
                .await?
                .acp_session_id
        );
        assert_eq!(fixture.pid("pid")?, pid);
        let definition = fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions["business-peer"]
            .clone();
        let mut renamed = definition.definition.clone();
        renamed.display_name = "Only the name changed".into();
        fixture
            .runtime
            .config_runtime
            .save_acp_definition(&renamed, Some(definition.document_revision))?;
        assert_eq!(
            fixture
                .runtime
                .config_runtime
                .read_acp_definitions()
                .definitions["business-peer"]
                .connection_revision,
            fixture.revision
        );
        fixture
            .runtime
            .accounts()
            .start_acp_auth(StartAcpAuthRequest {
                operation_id: "second-check".into(),
                account_id: "business-peer".into(),
                expected_connection_revision: fixture.revision,
                action: AcpAuthAction::Check,
            })?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none()
                && matches!(account.state, AcpAuthState::Verified { .. })
        })
        .await;
        let probe_log = fixture.home.path().join("probe-calls");
        let calls = std::fs::read_to_string(&probe_log)?;
        assert!(matches!(
            fixture
                .runtime
                .accounts()
                .read_acp_initial_configuration("business-peer", fixture.revision, false)
                .await?,
            crate::AcpConfigCacheState::Ready { .. }
        ));
        assert_eq!(std::fs::read_to_string(probe_log)?, calls);
        assert!(
            fixture
                .runtime
                .acp()
                .close_session(first.target)
                .await?
                .local_complete
        );
        assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
        fixture
            .runtime
            .acp()
            .prompt_session(
                second.target.clone(),
                vec![pl_acp::session::schema::ContentBlock::Text(
                    pl_acp::session::schema::TextContent::new("only the second member"),
                )],
            )
            .await?;
        loop {
            if let Some(AcpSessionEvent::Completed { completed }) =
                second.observation.as_mut().unwrap().recv().await
            {
                assert!(completed.result.is_ok());
                break;
            }
        }
        let calls = std::fs::read_to_string(fixture.home.path().join("calls"))?;
        assert_eq!(
            calls.lines().filter(|call| *call == "initialize").count(),
            1
        );
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            1
        );
        let process_cwd = std::fs::read_to_string(fixture.home.path().join("process-cwd"))?;
        assert_ne!(process_cwd, fixture.workspace.path);
        let sessions = std::fs::read_to_string(fixture.home.path().join("sessions"))?;
        let sessions: Vec<serde_json::Value> = sessions
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            sessions
                .iter()
                .filter(|session| session["cwd"] == process_cwd && session["mcp"] == false)
                .count(),
            2
        );
        assert_eq!(
            sessions
                .iter()
                .filter(|session| session["cwd"] == fixture.workspace.path
                    && session["mcp"] == true)
                .count(),
            2
        );
        let definition = fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions["business-peer"]
            .clone();
        let mut changed = definition.definition;
        changed
            .env
            .insert("SYNTHETIC_GENERATION".into(), "two".into());
        fixture
            .runtime
            .config_runtime
            .save_acp_definition(&changed, Some(definition.document_revision))?;
        assert!(
            fixture
                .runtime
                .acp()
                .prompt_session(second.target, vec![])
                .await
                .is_err()
        );
        let revision = fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions["business-peer"]
            .connection_revision;
        let mut replacement = fixture
            .runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "business-peer".into(),
                expected_connection_revision: revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: None,
                intent: AcpOpenIntent::New,
            })
            .await?;
        Fixture::ready(&mut replacement).await?;
        replacement.completion.wait().await?;
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "old process was reaped before replacement became ready"
        );
        assert_ne!(fixture.pid("pid")?, pid);
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            2
        );
        let calls = std::fs::read_to_string(fixture.home.path().join("calls"))?;
        assert_eq!(
            calls.lines().filter(|call| *call == "initialize").count(),
            2
        );
        assert_eq!(
            calls
                .lines()
                .filter(|call| *call == "session/prompt")
                .count(),
            1,
            "retirement cannot replay accepted input"
        );
        let final_pid = fixture.pid("pid")?;
        fixture.runtime.shutdown_runtime().await?;
        assert!(!std::path::Path::new(&format!("/proc/{final_pid}")).exists());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn acp_template_background_prepare_is_shared_nonblocking_and_never_autoauthenticates()
-> Result<()> {
    let fixture = Fixture::disabled("initialize-hold").await?;
    with_cleanup(&fixture.runtime, async {
        let script = format!("#!/usr/bin/python3\n{}", crate::acp_transport_fixture::PEER);
        crate::studio::runtime::acp_install::seed_synthetic_install(
            fixture.runtime.store.product().paths(),
            script.as_bytes(),
        );
        let entry = fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions["business-peer"]
            .clone();
        let mut definition = entry.definition;
        definition.enabled = true;
        definition.launch =
            crate::config::AcpLaunch::Template(crate::config::AcpProvider::Antigravity);
        // Config returns while initialize is still deliberately held by the peer.
        fixture
            .runtime
            .config_runtime
            .save_acp_definition(&definition, Some(entry.document_revision))?;
        request_fixture_configuration(&fixture.runtime).await?;
        marker(&fixture.home.path().join("initializing")).await;
        let one = fixture
            .runtime
            .accounts
            .acp_accounts
            .connection(&definition)?;
        let two = fixture
            .runtime
            .accounts
            .acp_accounts
            .connection(&definition)?;
        assert!(Arc::ptr_eq(&one, &two));
        let waiter = tokio::spawn(async move { two.prepared().await });
        tokio::task::yield_now().await;
        waiter.abort();
        assert!(matches!(waiter.await, Err(error) if error.is_cancelled()));
        assert!(
            !one.cancel.is_cancelled(),
            "waiter cancellation cannot withdraw shared preparation"
        );
        std::fs::write(fixture.home.path().join("mode"), "auth")?;
        std::fs::write(fixture.home.path().join("release-init"), "continue")?;
        let required = wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(account.state, AcpAuthState::Required { .. })
        })
        .await;
        let calls = std::fs::read_to_string(fixture.home.path().join("calls"))?;
        assert_eq!(
            calls.lines().filter(|call| *call == "initialize").count(),
            1
        );
        assert!(!calls.contains("authenticate") && !calls.contains("session/prompt"));
        let pid = fixture.pid("pid")?;
        fixture
            .runtime
            .accounts()
            .continue_acp_auth(ContinueAcpAuthRequest {
                operation_id: "explicit-login".into(),
                account_id: "business-peer".into(),
                expected_connection_revision: required.connection_revision,
                target_operation_id: required.active_operation.unwrap().operation_id,
                method_id: "login".into(),
            })?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none()
                && matches!(account.state, AcpAuthState::Verified { .. })
        })
        .await;
        let mut business = fixture
            .runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "business-peer".into(),
                expected_connection_revision: required.connection_revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: None,
                intent: AcpOpenIntent::New,
            })
            .await?;
        Fixture::ready(&mut business).await?;
        business.completion.wait().await?;
        fixture
            .runtime
            .accounts()
            .start_acp_auth(StartAcpAuthRequest {
                operation_id: "explicit-usage".into(),
                account_id: "business-peer".into(),
                expected_connection_revision: required.connection_revision,
                action: AcpAuthAction::QueryUsage,
            })?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none() && account.usage.is_some()
        })
        .await;
        assert!(
            fixture
                .runtime
                .acp()
                .session_snapshot(business.target)
                .await?
                .ready
        );
        assert_eq!(fixture.pid("pid")?, pid);
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            1
        );
        let calls = std::fs::read_to_string(fixture.home.path().join("calls"))?;
        assert_eq!(
            calls.lines().filter(|call| *call == "authenticate").count(),
            1
        );
        assert_eq!(
            calls
                .lines()
                .filter(|call| *call == "session/prompt")
                .count(),
            1
        );
        fixture.runtime.shutdown_runtime().await?;
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        // Startup restores the account without starting the peer before demand.
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(fixture.home.path().join("studio")),
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        with_cleanup(&runtime, async {
            assert_eq!(
                std::fs::read_to_string(fixture.home.path().join("spawns"))?
                    .lines()
                    .count(),
                1
            );
            request_fixture_configuration(&runtime).await?;
            wait_account_state(&runtime, "business-peer", |account| {
                account.active_operation.is_none()
                    && matches!(account.state, AcpAuthState::Verified { .. })
            })
            .await;
            assert_eq!(
                std::fs::read_to_string(fixture.home.path().join("spawns"))?
                    .lines()
                    .count(),
                2
            );
            let calls = std::fs::read_to_string(fixture.home.path().join("calls"))?;
            assert_eq!(
                calls.lines().filter(|call| *call == "authenticate").count(),
                1
            );
            assert_eq!(
                calls.lines().filter(|call| *call == "session/load").count(),
                0
            );
            let pid = fixture.pid("pid")?;
            runtime.shutdown_runtime().await?;
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
            Ok(())
        })
        .await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn acp_different_accounts_keep_remote_ids_and_retirement_isolated() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    with_cleanup(&fixture.runtime, async {
        let mut first = fixture.open().await?;
        Fixture::ready(&mut first).await?;
        first.completion.wait().await?;
        let entry = fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions["business-peer"]
            .clone();
        let first_owner = fixture
            .runtime
            .accounts
            .acp_accounts
            .connection(&entry.definition)?;
        let other_root = fixture.home.path().join("other-peer");
        std::fs::create_dir(&other_root)?;
        std::fs::write(other_root.join("mode"), "replay")?;
        let mut definition = entry.definition.clone();
        definition.id = "other-peer".into();
        definition.env.insert(
            "ACP_FIXTURE_ROOT".into(),
            other_root.to_string_lossy().into_owned(),
        );
        fixture
            .runtime
            .config_runtime
            .save_acp_definition(&definition, None)?;
        let revision = fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions["other-peer"]
            .connection_revision;
        let mut second = fixture
            .runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "other-peer".into(),
                expected_connection_revision: revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: None,
                intent: AcpOpenIntent::New,
            })
            .await?;
        Fixture::ready(&mut second).await?;
        second.completion.wait().await?;
        assert_eq!(
            fixture
                .runtime
                .acp()
                .session_snapshot(first.target.clone())
                .await?
                .acp_session_id,
            fixture
                .runtime
                .acp()
                .session_snapshot(second.target.clone())
                .await?
                .acp_session_id,
            "identical remote IDs belong to different connection scopes"
        );
        let first_pid = fixture.pid("pid")?;
        let second_pid: u32 = std::fs::read_to_string(other_root.join("pid"))?.parse()?;
        assert_ne!(first_pid, second_pid);
        let mut disabled = entry.definition;
        disabled.enabled = false;
        fixture
            .runtime
            .config_runtime
            .save_acp_definition(&disabled, Some(entry.document_revision))?;
        first_owner.close().await?;
        assert!(!std::path::Path::new(&format!("/proc/{first_pid}")).exists());
        assert!(std::path::Path::new(&format!("/proc/{second_pid}")).exists());
        fixture
            .runtime
            .acp()
            .prompt_session(
                second.target.clone(),
                vec![pl_acp::session::schema::ContentBlock::Text(
                    pl_acp::session::schema::TextContent::new("other account still works"),
                )],
            )
            .await?;
        loop {
            if let Some(AcpSessionEvent::Completed { completed }) =
                second.observation.as_mut().unwrap().recv().await
            {
                assert!(completed.result.is_ok());
                break;
            }
        }
        assert_eq!(
            std::fs::read_to_string(other_root.join("calls"))?
                .lines()
                .filter(|call| *call == "initialize")
                .count(),
            1
        );
        fixture.runtime.shutdown_runtime().await?;
        assert!(!std::path::Path::new(&format!("/proc/{second_pid}")).exists());
        Ok(())
    })
    .await
}
#[tokio::test]
async fn generic_background_connection_restarts_without_replaying_sessions_or_prompts() -> Result<()>
{
    let fixture = Fixture::new("replay").await?;
    with_cleanup(&fixture.runtime, async {
        request_fixture_configuration(&fixture.runtime).await?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(account.connection, AcpConnectionState::Ready)
                && matches!(account.state, AcpAuthState::Verified { .. })
                && account.active_operation.is_none()
        })
        .await;
        assert!(
            fixture
                .runtime
                .accounts
                .acp_accounts
                .inner
                .lock()
                .accepted
                .is_empty()
        );
        let first_pid = fixture.pid("pid")?;
        let mut first = fixture.open().await?;
        Fixture::ready(&mut first).await?;
        first.completion.wait().await?;
        let mut second = fixture.open().await?;
        Fixture::ready(&mut second).await?;
        second.completion.wait().await?;
        assert_eq!(fixture.pid("pid")?, first_pid);
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            1
        );
        assert!(
            std::process::Command::new("/bin/kill")
                .args(["-KILL", &first_pid.to_string()])
                .status()?
                .success()
        );
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(
                account.connection,
                AcpConnectionState::Retrying { attempt: 1, .. }
            )
        })
        .await;
        assert!(
            !std::path::Path::new(&format!("/proc/{first_pid}")).exists(),
            "old process must be reaped before reconnect is scheduled"
        );
        tokio::time::pause();
        tokio::time::advance(crate::studio::runtime::acp_accounts::lifecycle::retry_delay(1)).await;
        tokio::time::resume();
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(account.connection, AcpConnectionState::Ready)
                && matches!(account.state, AcpAuthState::Verified { .. })
                && account.active_operation.is_none()
        })
        .await;
        let next_pid = fixture.pid("pid")?;
        assert_ne!(next_pid, first_pid);
        assert!(
            fixture
                .runtime
                .accounts
                .acp_accounts
                .inner
                .lock()
                .accepted
                .is_empty(),
            "background reconnects do not consume command dedup identities"
        );
        assert!(
            fixture
                .runtime
                .acp()
                .prompt_session(
                    first.target,
                    vec![pl_acp::session::schema::ContentBlock::Text(
                        pl_acp::session::schema::TextContent::new("must not replay")
                    )]
                )
                .await
                .is_err()
        );
        let mut next = fixture.open().await?;
        Fixture::ready(&mut next).await?;
        next.completion.wait().await?;
        let calls = std::fs::read_to_string(fixture.home.path().join("calls"))?;
        assert_eq!(
            calls.lines().filter(|line| *line == "initialize").count(),
            2
        );
        assert!(!calls.lines().any(|line| line == "session/prompt"));
        assert_eq!(fixture.pid("pid")?, next_pid);
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            2
        );
        for (stable, expected_attempt) in [(false, 2), (true, 1)] {
            let old_pid = fixture.pid("pid")?;
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(if stable { 60 } else { 59 })).await;
            tokio::time::resume();
            if !stable {
                // Inject the observed stop boundary before a delayed physical exit.
                // Cleanup crossing 60 seconds must not reset this short-lived instance.
                let account =
                    fixture.runtime.accounts.acp_accounts.inner.lock().slots["business-peer"]
                        .connection
                        .as_ref()
                        .expect("ready account")
                        .clone();
                fixture
                    .runtime
                    .accounts
                    .acp_accounts
                    .inner
                    .connection_state(&account, AcpConnectionState::Stopping);
                tokio::time::pause();
                tokio::time::advance(Duration::from_secs(10)).await;
                tokio::time::resume();
            }
            assert!(
                std::process::Command::new("/bin/kill")
                    .args(["-KILL", &old_pid.to_string()])
                    .status()?
                    .success()
            );
            wait_account_state(&fixture.runtime, "business-peer", |account| {
                matches!(account.connection, AcpConnectionState::Retrying { attempt, .. }
                    if attempt == expected_attempt)
            })
            .await;
            assert!(!std::path::Path::new(&format!("/proc/{old_pid}")).exists());
            tokio::time::pause();
            tokio::time::advance(
                crate::studio::runtime::acp_accounts::lifecycle::retry_delay(expected_attempt),
            )
            .await;
            tokio::time::resume();
            wait_account_state(&fixture.runtime, "business-peer", |account| {
                matches!(account.connection, AcpConnectionState::Ready)
                    && matches!(account.state, AcpAuthState::Verified { .. })
                    && account.active_operation.is_none()
            })
            .await;
            assert_ne!(fixture.pid("pid")?, old_pid);
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn disabling_during_reconnect_cancels_the_original_deadline() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    with_cleanup(&fixture.runtime, async {
        request_fixture_configuration(&fixture.runtime).await?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(account.state, AcpAuthState::Verified { .. })
                && account.active_operation.is_none()
        })
        .await;
        let pid = fixture.pid("pid")?;
        assert!(
            std::process::Command::new("/bin/kill")
                .args(["-KILL", &pid.to_string()])
                .status()?
                .success()
        );
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(account.connection, AcpConnectionState::Retrying { .. })
        })
        .await;
        let entry = fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions["business-peer"]
            .clone();
        let mut disabled = entry.definition;
        disabled.enabled = false;
        tokio::time::pause();
        let saved = fixture
            .runtime
            .config_runtime
            .save_acp_definition(&disabled, Some(entry.document_revision));
        tokio::time::advance(Duration::from_secs(120)).await;
        tokio::time::resume();
        saved?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(account.connection, AcpConnectionState::Stopped)
                && account.active_operation.is_none()
        })
        .await;
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            1
        );
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn invalid_enabled_command_is_blocked_without_retry_or_command_ledger_growth() -> Result<()> {
    let fixture = Fixture::disabled("replay").await?;
    with_cleanup(&fixture.runtime, async {
        let entry = fixture.runtime.config_runtime.read_acp_definitions().definitions["business-peer"].clone();
        let mut invalid = entry.definition;
        invalid.enabled = true;
        invalid.launch = crate::config::AcpLaunch::Command {
            command: fixture.home.path().join("missing-executable").to_string_lossy().into_owned(), args: vec![],
        };
        fixture.runtime.config_runtime.save_acp_definition(&invalid, Some(entry.document_revision),
        )?;
        request_fixture_configuration(&fixture.runtime).await?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(&account.connection, AcpConnectionState::Blocked { failure } if failure.code == AcpAuthFailureCode::MissingExecutable)
                && account.active_operation.is_none()
        }).await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(120)).await;
        tokio::time::resume();
        assert!(!fixture.home.path().join("spawns").exists());
        assert!(fixture.runtime.accounts.acp_accounts.inner.lock().accepted.is_empty());
        assert!(fixture.runtime.accounts.acp_accounts.inner.lock().slots["business-peer"].lifecycle.retry_at.is_none());
        Ok(())
    }).await
}

#[tokio::test]
async fn exit_reports_acp_cleanup_failure_after_the_active_connection_retires() -> Result<()> {
    let fixture = Fixture::disabled("replay").await?;
    let (mut account, release) = pending_account(&fixture.runtime);
    let connection = Arc::get_mut(&mut account).expect("unregistered connection");
    connection.account_id = "business-peer".into();
    connection.revision = fixture.revision;
    *connection.issue.lock() = Some("synthetic ACP cleanup failure".into());
    let weak = Arc::downgrade(&account);
    fixture
        .runtime
        .accounts
        .acp_accounts
        .inner
        .lock()
        .slots
        .get_mut("business-peer")
        .expect("fixture account")
        .connection = Some(account);

    let early_issues = fixture.runtime.fence_exit_admission().await;
    release.send(()).expect("original task retained");
    wait_retired(&fixture.runtime, &weak).await;
    let report = fixture
        .runtime
        .shutdown_runtime_for_exit(28_000, early_issues)
        .await;
    assert_eq!(report.outcome, crate::StudioShutdownOutcome::Degraded);
    assert_eq!(report.persistence, crate::StudioPendingPersistence::Drained);
    assert_eq!(report.issues.len(), 1, "{report:?}");
    assert_eq!(report.issues[0].stage, "acpAuth");
    Ok(())
}

#[tokio::test]
async fn exit_reclaims_demanded_acp_peer_with_unanswered_initialize() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    with_cleanup(&fixture.runtime, async {
        request_fixture_configuration(&fixture.runtime).await?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none()
                && matches!(account.state, AcpAuthState::Verified { .. })
        })
        .await;
        Ok(())
    })
    .await?;

    let studio_home = fixture.home.path().join("studio");
    let mode = fixture.home.path().join("mode");
    let calls = fixture.home.path().join("calls");
    let previous_calls = std::fs::read_to_string(&calls)?;
    std::fs::write(&mode, "initialize-hold")?;
    let options = || StudioRuntimeOptions {
        studio_home: Some(studio_home.clone()),
        host: StudioHostKind::Test,
        ..StudioRuntimeOptions::desktop()
    };
    let runtime = StudioRuntime::initialize(options()).await?;
    with_cleanup(&runtime, async {
        assert_eq!(std::fs::read_to_string(&calls)?, previous_calls);
        request_fixture_configuration(&runtime).await?;
        marker(&fixture.home.path().join("initializing")).await;
        let pid = fixture.pid("pid")?;
        let peer = PathBuf::from(format!("/proc/{pid}"));
        assert!(peer.exists(), "peer must be alive while holding initialize");
        let auth = runtime.accounts().read_acp_auth_state();
        assert_eq!(auth.accounts[0].connection, AcpConnectionState::Starting);
        assert!(auth.accounts[0].active_operation.is_some());

        let started = tokio::time::Instant::now();
        let report = runtime.shutdown_runtime_for_exit(28_000, Vec::new()).await;
        let elapsed = started.elapsed();
        assert!(report.is_clean(), "exit took {elapsed:?}: {report:?}");
        assert!(elapsed < Duration::from_secs(4), "exit took {elapsed:?}");
        assert_eq!(report.persistence, crate::StudioPendingPersistence::Drained);
        assert!(
            !peer.exists(),
            "peer {pid} was not reaped when exit completed"
        );
        assert!(
            runtime.accounts().read_acp_auth_state().accounts[0]
                .active_operation
                .is_none()
        );
        assert_eq!(
            std::fs::read_to_string(&calls)?.strip_prefix(&previous_calls),
            Some("initialize\n")
        );
        Ok(())
    })
    .await?;

    std::fs::write(&mode, "replay")?;
    let reopened = StudioRuntime::initialize(options()).await?;
    with_cleanup(&reopened, async {
        let directory = reopened
            .sessions()
            .query_threads(&Default::default(), None, 1)
            .await?;
        assert!(
            directory
                .state
                .value()
                .expect("thread directory")
                .rows
                .is_empty()
        );
        request_fixture_configuration(&reopened).await?;
        wait_account_state(&reopened, "business-peer", |account| {
            account.active_operation.is_none()
                && matches!(account.state, AcpAuthState::Verified { .. })
        })
        .await;
        let pid = fixture.pid("pid")?;
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            3
        );
        reopened.shutdown_runtime().await?;
        assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn acp_business_observer_is_delivered_before_slow_shared_initialize() -> Result<()> {
    let fixture = Fixture::new("initialize-hold").await?;
    with_cleanup(&fixture.runtime, async {
        let opening = tokio::time::timeout(Duration::from_secs(5), fixture.open()).await;
        // Release even on a failed assertion so failure cleanup does not depend on killing
        // a blocked protocol fixture to establish the behavior under test.
        std::fs::write(fixture.home.path().join("mode"), "replay")?;
        std::fs::write(fixture.home.path().join("release-init"), "continue")?;
        let mut open = opening??;
        assert!(open.observation.is_some());
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            1
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn query_usage_on_ready_verified_connection_keeps_verified_and_single_process() -> Result<()>
{
    let fixture = Fixture::disabled("replay").await?;
    with_cleanup(&fixture.runtime, async {
        let script = format!("#!/usr/bin/python3\n{}", crate::acp_transport_fixture::PEER);
        crate::studio::runtime::acp_install::seed_synthetic_install(
            fixture.runtime.store.product().paths(),
            script.as_bytes(),
        );
        let entry = fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions["business-peer"]
            .clone();
        let mut template = entry.definition;
        template.enabled = true;
        template.launch =
            crate::config::AcpLaunch::Template(crate::config::AcpProvider::Antigravity);
        fixture
            .runtime
            .config_runtime
            .save_acp_definition(&template, Some(entry.document_revision))?;
        request_fixture_configuration(&fixture.runtime).await?;
        let ready = wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none()
                && matches!(account.connection, AcpConnectionState::Ready)
                && matches!(account.state, AcpAuthState::Verified { .. })
        })
        .await;
        let pid = fixture.pid("pid")?;

        fixture
            .runtime
            .accounts()
            .start_acp_auth(StartAcpAuthRequest {
                operation_id: "usage-1".into(),
                account_id: "business-peer".into(),
                expected_connection_revision: ready.connection_revision,
                action: AcpAuthAction::QueryUsage,
            })?;
        let finished = wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none() && account.usage.is_some()
        })
        .await;
        assert!(matches!(finished.state, AcpAuthState::Verified { .. }));
        assert!(matches!(
            finished.usage,
            Some(crate::AcpUsageObservation {
                state: crate::AcpUsageState::Ready { .. },
                ..
            })
        ));

        // Cancelling a held QueryUsage on Ready + Verified also preserves Verified & usage.
        std::fs::write(fixture.home.path().join("mode"), "prompt-hold")?;
        fixture
            .runtime
            .accounts()
            .start_acp_auth(StartAcpAuthRequest {
                operation_id: "usage-cancel".into(),
                account_id: "business-peer".into(),
                expected_connection_revision: ready.connection_revision,
                action: AcpAuthAction::QueryUsage,
            })?;
        marker(&fixture.home.path().join("prompting")).await;
        let active = wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_some()
        })
        .await;
        assert!(matches!(active.state, AcpAuthState::Verified { .. }));
        assert_eq!(
            active.active_operation.unwrap().action,
            AcpAuthAction::QueryUsage
        );
        fixture
            .runtime
            .accounts()
            .cancel_acp_auth(CancelAcpAuthRequest {
                operation_id: "cancel-usage-op".into(),
                account_id: "business-peer".into(),
                target_operation_id: "usage-cancel".into(),
            })?;
        std::fs::write(fixture.home.path().join("release"), "continue")?;
        let after_cancel = wait_account_state(&fixture.runtime, "business-peer", |account| {
            account.active_operation.is_none()
        })
        .await;
        assert!(matches!(after_cancel.state, AcpAuthState::Verified { .. }));
        assert_eq!(after_cancel.usage, finished.usage);
        assert_eq!(fixture.pid("pid")?, pid);
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            1
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn business_open_wakes_retrying_backoff_immediately() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    with_cleanup(&fixture.runtime, async {
        request_fixture_configuration(&fixture.runtime).await?;
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(account.connection, AcpConnectionState::Ready)
                && matches!(account.state, AcpAuthState::Verified { .. })
                && account.active_operation.is_none()
        })
        .await;
        let first_pid = fixture.pid("pid")?;
        // Force a long retry backoff after the process dies by seeding prior attempts.
        fixture
            .runtime
            .accounts
            .acp_accounts
            .inner
            .lock()
            .slots
            .get_mut("business-peer")
            .expect("slot exists")
            .lifecycle
            .seed_attempts_for_test(5);
        assert!(
            std::process::Command::new("/bin/kill")
                .args(["-KILL", &first_pid.to_string()])
                .status()?
                .success()
        );
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(account.connection, AcpConnectionState::Retrying { .. })
        })
        .await;
        assert!(
            fixture.runtime.accounts.acp_accounts.inner.lock().slots["business-peer"]
                .lifecycle
                .retry_at
                .is_some_and(
                    |deadline| deadline > tokio::time::Instant::now() + Duration::from_secs(10)
                )
        );
        let mut open = tokio::time::timeout(Duration::from_secs(5), fixture.open()).await??;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            2
        );
        let second_pid = fixture.pid("pid")?;
        assert_ne!(second_pid, first_pid);
        assert!(std::path::Path::new(&format!("/proc/{second_pid}")).exists());
        Ok(())
    })
    .await
}

/// Hold a real Program's owned-resource join, not the caller's observation.
struct PausedProgramResource {
    pause: crate::studio::io_pause::IoPause,
    joining: AtomicBool,
    releases: std::sync::atomic::AtomicUsize,
}

impl any_agent::thread::ThreadResource for PausedProgramResource {
    fn begin_shutdown(&self) {}

    fn stop_and_join(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async {
            assert!(
                !self.joining.swap(true, Ordering::AcqRel),
                "concurrent Program join"
            );
            self.pause.reach("program").await;
            self.joining.store(false, Ordering::Release);
        })
    }

    fn release(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async {
            assert!(
                !self.joining.load(Ordering::Acquire),
                "release raced its Program join"
            );
            self.releases.fetch_add(1, Ordering::AcqRel);
        })
    }
}

struct ProgramClosePause {
    resource: Arc<PausedProgramResource>,
    entered: tokio::sync::oneshot::Receiver<()>,
    release: tokio::sync::oneshot::Sender<()>,
}

fn pause_program_close(member: &AcpResources) -> Result<ProgramClosePause> {
    let resource = Arc::new(PausedProgramResource {
        pause: Default::default(),
        joining: false.into(),
        releases: 0.into(),
    });
    let (entered, release) = resource.pause.arm("program");
    member
        .program_owner
        .get()
        .context("prepared Program")?
        .register_owned_resource(resource.clone())?;
    Ok(ProgramClosePause {
        resource,
        entered,
        release,
    })
}

#[tokio::test]
async fn account_resumes_after_unobserved_program_close() -> Result<()> {
    let fixture = Fixture::new("prompt-exit").await?;
    with_cleanup(&fixture.runtime, async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target.clone();
        let owner = fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("Session owner")?;
        let member = owner
            .resident_acp(&target.thread_id)?
            .context("resident ACP")?;
        let ProgramClosePause {
            resource,
            entered,
            release,
        } = pause_program_close(&member)?;
        let original_pid = fixture.pid("pid")?;
        fixture
            .runtime
            .acp()
            .prompt_session(
                target.clone(),
                vec![pl_acp::session::schema::ContentBlock::Text(
                    pl_acp::session::schema::TextContent::new("a prompt with an unknown outcome"),
                )],
            )
            .await?;
        tokio::time::timeout(Duration::from_secs(10), entered)
            .await
            .context("the account supervisor did not start the original Program close")??;
        // The original peer has already observed prompt-exit; only its successor sees replay.
        tokio::fs::write(fixture.home.path().join("mode"), "replay").await?;

        let request = OpenAcpSessionRequest {
            account_id: "business-peer".into(),
            expected_connection_revision: fixture.revision,
            workspace_id: fixture.workspace.id.clone(),
            thread_id: Some(target.thread_id),
            intent: AcpOpenIntent::Recover {
                session_id: "remote-one".into(),
            },
        };
        let error = match tokio::time::timeout(
            Duration::from_secs(10),
            fixture.runtime.acp().open_session(request.clone()),
        )
        .await
        .context("Recover did not stop observing at its close deadline")?
        {
            Err(error) => crate::studio_error_from_anyhow(error),
            Ok(_) => {
                anyhow::bail!("Recover succeeded while the previous Program still owned resources")
            }
        };
        assert_eq!(error.code, crate::StudioErrorCode::Busy);
        assert!(error.retryable && member.has_obligations());
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(&account.connection, AcpConnectionState::Blocked { failure }
                if failure.code == AcpAuthFailureCode::Cleanup)
        })
        .await;

        release
            .send(())
            .expect("background Program join survives observation expiry");
        // Do not call close or Recover again until the original supervisor has left
        // Blocked and reconnected on its own.
        wait_account_state(&fixture.runtime, "business-peer", |account| {
            matches!(account.connection, AcpConnectionState::Ready)
        })
        .await;
        assert_ne!(fixture.pid("pid")?, original_pid);
        assert!(!member.has_obligations());
        assert_eq!(resource.releases.load(Ordering::Acquire), 1);

        let mut reopened = fixture.runtime.acp().open_session(request).await?;
        Fixture::ready(&mut reopened).await?;
        assert_ne!(target.instance, reopened.target.instance);
        assert_eq!(
            tokio::fs::read_to_string(fixture.home.path().join("business-calls")).await?,
            "session/new\nsession/prompt\nsession/load\n"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn preserve_close_upgrades_to_deletion_in_the_same_program_join() -> Result<()> {
    use crate::session::ClosePurpose;

    let fixture = Fixture::new("replay").await?;
    with_cleanup(&fixture.runtime, async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let owner = fixture.runtime.session_commands.domain.table().get(&crate::SessionId::new(open.target.session_id.clone())?)
            .context("Session owner")?;
        let member = owner.resident_acp(&open.target.thread_id)?.context("resident ACP")?;
        let history = member.program_history_for_test().context("real History writer")?;
        let ProgramClosePause { resource, entered, release } = pause_program_close(&member)?;
        let preserve = member.close();
        tokio::pin!(preserve);
        tokio::select! {
            result = &mut preserve => anyhow::bail!("preserving close bypassed its Program join: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(2), entered) => result??,
        }
        let delete = member.close_with_purpose(ClosePurpose::Delete);
        tokio::pin!(delete);
        tokio::select! {
            biased;
            result = &mut delete => anyhow::bail!("deleting close bypassed the in-flight join: {result:?}"),
            () = std::future::ready(()) => {}
        }
        release.send(()).expect("original join still waiting");
        let (preserve, delete) = tokio::join!(preserve, delete);
        preserve.require_complete()?;
        delete.require_complete()?;
        assert!(history.deletion_joined_for_test(), "the not-yet-started History stage must use Delete");
        assert!(member.close().await.local_complete());
        assert_eq!(resource.releases.load(Ordering::Acquire), 1);
        Ok(())
    }).await
}

#[tokio::test]
async fn recover_during_session_close_never_waits_for_the_program_permit() -> Result<()> {
    recover_interleaved_with_session_close(false).await
}

#[tokio::test]
async fn recover_admitted_before_session_close_only_observes_retirement_within_its_budget()
-> Result<()> {
    recover_interleaved_with_session_close(true).await
}

async fn recover_interleaved_with_session_close(already_admitted: bool) -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    with_cleanup(&fixture.runtime, async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target;
        let session = fixture.runtime.session_commands.domain.table().get(&crate::SessionId::new(target.session_id)?)
            .context("Session owner")?;
        let member = session.resident_acp(&target.thread_id)?.context("ACP member")?;
        let ProgramClosePause { resource, entered, release } = pause_program_close(&member)?;
        let request = OpenAcpSessionRequest {
            account_id: "business-peer".into(),
            expected_connection_revision: fixture.revision,
            workspace_id: fixture.workspace.id.clone(),
            thread_id: Some(target.thread_id.clone()),
            intent: AcpOpenIntent::Recover { session_id: "remote-one".into() },
        };
        let mut recover = Box::pin(fixture.runtime.acp().open_session(request));
        let resume = if already_admitted {
            member.cancel();
            let (admitted, resume) = member.recover_retire_pause.arm(&target.thread_id);
            tokio::select! {
                result = &mut recover => anyhow::bail!("Recover did not reach the retirement boundary: {:?}", result.err()),
                result = tokio::time::timeout(Duration::from_secs(5), admitted) => result??,
            }
            Some(resume)
        } else {
            None
        };
        let mut closing = Box::pin(session.close_session());
        tokio::select! {
            result = &mut closing => anyhow::bail!("Session close bypassed its Program: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(5), entered) => result??,
        }
        assert_eq!(session.phase(), crate::session::SessionPhase::Closing);
        if let Some(resume) = resume {
            resume.send(()).expect("admitted Recover still owns its observation");
        }
        let budget = if already_admitted {
            AcpResources::CLOSE_OBSERVATION + Duration::from_secs(2)
        } else {
            // This Recover can reject the closed admission without observing the Program.
            Duration::from_secs(2)
        };
        let result = tokio::time::timeout(budget, recover).await
            .context("Recover must not wait for the Session's unbounded join")?;
        let error = result.err().context("Recover admitted new work while Session was closing")?;
        let error = crate::studio_error_from_anyhow(error);
        assert_eq!(error.code, crate::StudioErrorCode::Busy);
        assert!(error.retryable && member.has_obligations());

        // Even unrelated admission checks can obtain the permit while Program is held.
        drop(tokio::time::timeout(Duration::from_secs(2), session.agent_operation(&target.thread_id)).await?);
        release.send(()).expect("original Session still owns its Program join");
        let failures = tokio::time::timeout(Duration::from_secs(5), closing).await?;
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(session.phase(), crate::session::SessionPhase::Closed);
        assert_eq!(resource.releases.load(Ordering::Acquire), 1);
        assert!(!member.has_obligations());
        Ok(())
    }).await
}
