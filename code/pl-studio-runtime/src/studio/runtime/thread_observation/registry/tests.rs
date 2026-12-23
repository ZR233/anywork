use super::*;
use crate::studio::runtime::{configure, test_native_configuration, test_options as options};
use any_agent::thread::ThreadLifecycle;
use anyhow::Context;
use futures::poll;
use pl_studio_session::thread_projection::LiveProjection;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn terminal_history_and_current_close_while_display_and_statistics_are_failed() -> Result<()>
{
    use crate::config::{ConfigPaths, ConfigStore};
    use any_agent::context::ContextContent;
    use any_agent::thread::{ModelStepLimit, TurnInput, TurnOutcome};
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
    use pl_studio_statistics::service::CallReadControl;
    use std::time::Duration;

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let endpoint = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "terminal-cut",
        0,
        Reply::Sse(responses_text(
            "saved response",
            "response-id",
            "standalone-model",
        )),
    )])
    .await?;
    let config = test_native_configuration(&endpoint)?;
    ConfigStore::new(
        ConfigPaths::from_config_dir(&home),
        crate::config::test_config_environment(),
    )
    .save(&config)?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let entered = CancellationToken::new();
    let resume = CancellationToken::new();
    let id = "terminal-display-fault";
    runtime.statistics_service().set_thread_read_control(
        id,
        CallReadControl::Pause {
            entered: entered.clone(),
            resume: resume.clone(),
        },
    );
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        runtime
            .create_thread_with_id(id, &project.id, "Terminal observation")
            .await?;
        let owner = runtime.ensure_thread_owner(id).await?;
        entered.cancelled().await;
        runtime.synchronize_thread_observation(id).await?;
        let path = runtime
            .store
            .product()
            .registered_session_paths(id)?
            .context_database();
        let current_writer = runtime
            .store
            .product()
            .thread_persistence()
            .current_writer(id, path.parent().context("Current directory")?.to_owned())
            .await?;
        assert_eq!(
            current_writer.snapshot().runtime_epoch,
            Some(owner.runtime_epoch())
        );
        let observer = runtime
            .thread_observations
            .observations_for_test(Some(id))
            .pop()
            .context("reliable observer was installed")?
            .1;
        observer
            .probe()
            .fail_terminal_display
            .store(true, Ordering::Relaxed);
        let completion = owner
            .run_turn(TurnInput {
                turn_id: "terminal-cut".into(),
                attempt_prefix: "terminal-cut".into(),
                content: vec![ContextContent::Text {
                    text: "terminal-cut".into(),
                }],
                max_model_steps: ModelStepLimit::Unlimited,
                cancellation: CancellationToken::new(),
            })
            .await?;
        assert_eq!(completion.outcome, TurnOutcome::Completed);
        runtime.synchronize_thread_observation(id).await?;
        assert!(
            observer
                .probe()
                .terminal_display_failures
                .load(Ordering::Relaxed)
                > 0
        );
        runtime.require_session(id)?.close(id).await?;
        let progress = observer.progress().borrow().clone();
        assert!(progress.finished);
        assert!(progress.error.is_none());
        assert!(progress.handoff > 0);
        assert!(
            observer
                .history_channel()
                .subscribe()
                .borrow()
                .committed_sequence
                >= progress.handoff
        );
        assert!(
            !resume.is_cancelled(),
            "the scoped statistics read must still be blocked"
        );
        let saved =
            pl_studio_storage::current_file::load_checkpoint(path.parent().unwrap(), id).await?;
        assert_eq!(saved.state.lifecycle, ThreadLifecycle::Closed);
        assert!(saved.state.execution.is_none());
        assert!(current_writer.is_joined());
        let final_save = current_writer.snapshot();
        assert_eq!(
            final_save.lifecycle,
            crate::agent_host::current_writer::CurrentLifecycle::Closed
        );
        assert!(!final_save.observer_registered);
        assert!(!final_save.dirty);
        assert_eq!(
            final_save
                .receipt
                .context("final Current save receipt")?
                .snapshot_revision,
            saved.snapshot_revision
        );
        Ok::<_, anyhow::Error>(())
    })
    .await;
    resume.cancel();
    let shutdown = runtime.shutdown_runtime().await;
    let requests = endpoint.finish().await;
    result??;
    shutdown?;
    requests?;
    Ok(())
}

#[tokio::test]
async fn reliable_owner_runs_before_the_first_metadata_frame_can_be_published() -> Result<()> {
    use crate::config::{ConfigPaths, ConfigStore};
    use any_agent::context::ContextContent;
    use any_agent::thread::{ModelStepLimit, TurnInput, TurnOutcome};
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
    use std::time::Duration;

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let endpoint = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "first-frame-retry",
        0,
        Reply::Sse(responses_text(
            "saved first response",
            "first-frame",
            "standalone-model",
        )),
    )])
    .await?;
    let config = test_native_configuration(&endpoint)?;
    ConfigStore::new(
        ConfigPaths::from_config_dir(&home),
        crate::config::test_config_environment(),
    )
    .save(&config)?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        let id = "initial-metadata-fault";
        let slot = runtime.thread_observations.observation_slot(id);
        slot.fail_initial_display.store(true, Ordering::Relaxed);
        let project = runtime.open_project(&workspace).await?;
        runtime
            .create_thread_with_id(id, &project.id, "Pending first frame")
            .await?;
        let owner = runtime.ensure_thread_owner(id).await?;
        let turn = owner
            .run_turn(TurnInput {
                turn_id: "first-frame-retry".into(),
                attempt_prefix: "first-frame-retry".into(),
                content: vec![ContextContent::Text {
                    text: "first-frame-retry".into(),
                }],
                max_model_steps: ModelStepLimit::Unlimited,
                cancellation: CancellationToken::new(),
            })
            .await?;
        assert_eq!(turn.outcome, TurnOutcome::Completed);
        runtime.synchronize_thread_observation(id).await?;
        let observer = runtime
            .thread_observations
            .observations_for_test(Some(id))
            .pop()
            .context("reliable observer")?
            .1;
        let progress = observer.progress().borrow().clone();
        assert!(progress.initialized && progress.error.is_none() && progress.handoff > 0);
        assert!(
            observer
                .history_channel()
                .subscribe()
                .borrow()
                .committed_sequence
                >= progress.handoff
        );
        assert!(slot.presentation_source().is_none());
        let epoch = owner.runtime_epoch();
        runtime
            .store
            .conversation_store(id)
            .await?
            .flush_current(epoch)
            .await?;
        let path = runtime
            .store
            .product()
            .registered_session_paths(id)?
            .context_database();
        let current =
            pl_studio_storage::current_file::load_checkpoint(path.parent().unwrap(), id).await?;
        assert_eq!(current.saved_runtime_epoch, epoch);
        assert!(current.state.execution.is_none());
        assert!(serde_json::to_string(&current.state.context)?.contains("saved first response"));

        let error = runtime
            .open_conversation_feed(id, 8)
            .await
            .expect_err("first-frame fault must be visible while it is still active");
        assert!(
            error.to_string().contains("display baseline failed"),
            "{error:#}"
        );
        assert!(observer.progress().borrow().error.is_none());
        assert!(slot.presentation_source().is_none());

        slot.fail_initial_display.store(false, Ordering::Relaxed);
        let feed = runtime.open_conversation_feed(id, 8).await?;
        let first = feed.session_meta_snapshot();
        assert_eq!(first.owner_epoch, epoch.to_string());
        assert_eq!(
            first
                .last_turn
                .context("recovered first frame's terminal turn")?
                .id,
            "first-frame-retry"
        );
        assert!(first.runtime.is_some());
        feed.close().await;
        Ok::<_, anyhow::Error>(())
    })
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let requests = endpoint.finish().await;
    result.context("reliable projection or first metadata recovery did not finish")??;
    shutdown?;
    requests?;
    Ok(())
}

#[path = "terminal_archive.rs"]
mod terminal_archive;

#[tokio::test]
async fn child_terminal_report_reaches_parent_while_display_fails() -> Result<()> {
    use crate::config::{ConfigPaths, ConfigStore, UserAgentProfile};
    use any_agent::thread::{ModelStepLimit, TurnInput, TurnOutcome};
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, ReplyStage, Step, responses_text};
    use pl_tool::collaboration::control::AgentCallContext;
    use pl_tool::collaboration::thread::AgentControlHost;
    use std::time::Duration;

    let temporary = tempfile::tempdir()?;
    let home = temporary.path().join("home");
    let workspace = temporary.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let terminal = ReplyStage::new();
    let body = format!(
        "# child report body\n\n{}\n\nEnd of report.",
        "验证 🧪: `quoted \"text\" and \\`.\n".repeat(2_000)
    );
    assert!(body.len() > 64 * 1024);
    let mut frames = responses_text(&body, "child-report", "standalone-model");
    let terminal_frames = frames.split_off(1);
    let protocol = Protocol::ResponsesHttp;
    let endpoint = FixtureServer::start(vec![
        Step::prompt(
            protocol,
            "child task",
            0,
            terminal.gated(frames, terminal_frames),
        ),
        Step::agent_report(
            protocol,
            "child report body",
            1,
            Reply::Sse(responses_text(
                "report received",
                "parent-reply",
                "standalone-model",
            )),
        )
        .optional(),
        Step::prompt(
            protocol,
            "read delivered report",
            2,
            Reply::Sse(responses_text("read", "parent-read", "standalone-model")),
        ),
    ])
    .await?;
    let config = test_native_configuration(&endpoint)?;
    ConfigStore::new(
        ConfigPaths::from_config_dir(&home),
        crate::config::test_config_environment(),
    )
    .save(&config)?;
    let (archive, mut archive_entered) = terminal_archive::ArchiveGate::new();
    let runtime =
        StudioRuntime::initialize(options(&home).with_run_export(archive.clone())).await?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        runtime.settings().save_user_agent_profile(
            "save-terminal-fixture".into(),
            None,
            "terminal-fixture",
            &UserAgentProfile {
                enabled: true,
                display_name: "Terminal fixture".into(),
                description: "Run one child Turn".into(),
                when_to_use: "Test terminal delivery".into(),
                workspace_mode: crate::AgentWorkspaceMode::Directory,
                binding: crate::AgentBinding::Native(crate::NativeAgentConfig {
                    route: Some(crate::NewThreadModelRoute {
                        account_id: "standalone-fixture".into(),
                        model_id: "standalone-model".into(),
                        effort: None,
                    }),
                    system_instructions: Some("Finish the fixture task.".into()),
                }),
            },
        )?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime
            .create_thread(&project.id, "Report recipient")
            .await?;
        let parent = runtime.ensure_thread_owner(&root.id).await?;
        let session = runtime.require_session(&root.id)?;
        let (caller, _, _) = runtime
            .workspaces
            .directory_state
            .agent_execution_identity(&root.id)
            .context("parent execution identity")?;
        let profiles = runtime.config_runtime.agent_profiles_snapshot()?;
        let delegation = crate::studio::delegation::saved(&parent.snapshot_shared())?
            .context("parent delegation configuration")?;
        let host = session.native_agent_host(
            &caller,
            &session.native_resources(&parent)?,
            &profiles,
            delegation,
        )?;
        let mut parent_updates = parent.subscribe();
        let inbox_before = parent.snapshot_shared().inbox_sequence;
        let spawned = host
            .spawn(
                AgentCallContext {
                    caller: caller.agent_id.clone(),
                    call_id: "terminal-fixture-spawn".into(),
                    cancellation: CancellationToken::new(),
                },
                serde_json::from_value(serde_json::json!({
                    "profileId": "terminal-fixture",
                    "taskSummary": "Send one terminal report",
                    "message": "child task",
                }))?,
            )
            .await?;
        assert!(
            spawned.receipt.message_accepted,
            "{:?}",
            spawned.message_error
        );
        let child = runtime
            .workspaces
            .directory_state
            .member_identity(
                &caller.session_id,
                &crate::AgentId::new(spawned.receipt.agent_id)?,
            )
            .context("child execution identity")?;
        let id = child.thread_id.as_str();
        terminal.wait_reached().await;
        runtime.synchronize_thread_observation(id).await?;
        let observer = runtime
            .thread_observations
            .observations_for_test(Some(id))
            .pop()
            .context("child's reliable observation")?
            .1;
        observer
            .probe()
            .fail_terminal_display
            .store(true, Ordering::Relaxed);
        let persistence = runtime.store.product().thread_persistence();
        archive.target(
            id.to_owned(),
            runtime.ensure_thread_owner(id).await?.runtime_epoch(),
            &persistence.history_channel(id),
            &persistence
                .shared_history(id)
                .context("original child History")?,
        )?;
        terminal.release();
        let report_id = archive_entered
            .recv()
            .await
            .context("original terminal batch never reached archive admission")??;
        while parent_updates
            .next_shared()
            .await
            .context("parent closed before delivery")?
            .inbox_sequence
            <= inbox_before
        {}
        assert_eq!(parent.snapshot_shared().inbox_sequence, inbox_before + 1);
        archive.release();
        session.close(id).await?;
        assert!(
            observer
                .probe()
                .terminal_display_failures
                .load(Ordering::Relaxed)
                > 0
        );
        assert_eq!(parent.snapshot_shared().inbox_sequence, inbox_before + 1);
        let outcome = parent
            .run_turn(TurnInput {
                turn_id: "parent-read".into(),
                attempt_prefix: "parent-read".into(),
                content: vec![any_agent::context::ContextContent::Text {
                    text: "read delivered report".into(),
                }],
                max_model_steps: ModelStepLimit::Unlimited,
                cancellation: CancellationToken::new(),
            })
            .await?;
        assert_eq!(outcome.outcome, TurnOutcome::Completed);
        let progress = observer.progress().borrow().clone();
        assert!(progress.finished && progress.error.is_none());
        let status = observer.history_channel().subscribe();
        assert!(status.borrow().committed_sequence >= progress.handoff);
        Ok::<_, anyhow::Error>(report_id)
    })
    .await;
    terminal.release();
    archive.release();
    let shutdown = runtime.shutdown_runtime().await;
    let requests = endpoint.finish().await;
    let report_id = result.context(
        "child terminal report did not reach the parent before archive was released, or close did not finish",
    )??;
    shutdown?;
    let requests = requests?;
    let mut observed = false;
    for request in requests.iter().filter(|request| request.accepted) {
        let input = &request.body["input"];
        let reports = input
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["role"] == "user")
            .flat_map(|item| item["content"].as_array().into_iter().flatten())
            .filter_map(|item| item["text"].as_str())
            .filter(|text| text.starts_with("[child_report] "))
            .collect::<Vec<_>>();
        if reports.is_empty() {
            continue;
        }
        let [report] = reports.as_slice() else {
            anyhow::bail!("duplicate terminal report in one model request");
        };
        let (header, delivered) = report.split_once("\n\n").context("report header")?;
        assert!(
            delivered == body,
            "provider received different report body ({} bytes instead of {})",
            delivered.len(),
            body.len()
        );
        assert_eq!(input.to_string().matches("# child report body").count(), 1);
        assert!(
            header
                .lines()
                .any(|line| line == format!("reportRef={report_id}"))
        );
        assert!(!header.contains("messages=") && !header.contains("lastTool="));
        observed = true;
    }
    assert!(observed, "expected a terminal report on the parent wire");
    Ok(())
}

#[tokio::test]
async fn agent_ledger_commit_only_runs_the_target_thread_projection() -> Result<()> {
    use crate::studio::records::row_projection;
    use any_agent::thread::ApiCallEventSink;
    use pl_studio_statistics::ledger::calls::test_support::native_call_fixture;
    use pl_studio_statistics::ledger::calls::{CallAgentKey, CallIdentity};
    use pl_studio_storage::studio_store::directory::{DirectoryDelta, SessionDirectoryUpsert};
    use std::time::Duration;

    let (history, active) = (4, 2);
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let endpoint = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let result = async {
        let workspace = temp.path().join("target");
        let unrelated = temp.path().join("other");
        std::fs::create_dir(&workspace)?;
        std::fs::create_dir(&unrelated)?;
        let project = runtime.open_project(&workspace).await?;
        let other_project = runtime.open_project(&unrelated).await?;
        let mut seed = pl_studio_storage::catalog::CatalogDelta::default();
        let mut cold_rows = Vec::with_capacity(history - 1);
        for index in 0..history {
            let (mut entry, session, agent) =
                DirectoryDelta::register_session(SessionDirectoryUpsert {
                    session_id: format!("cold-{index}"),
                    workspace_id: &other_project.id,
                    title: "Cold observation fixture",
                    mode: crate::mode::ThreadModeId::auto(),
                    workspace_mode: crate::ThreadWorkspaceMode::Local,
                    workspace_path: unrelated.to_string_lossy().into_owned(),
                    role: crate::config::ROOT_AGENT_ROUTE_KEY,
                });
            if index == 0 {
                // The cold feed below opens this session's real history and manifest.
                runtime
                    .workspaces
                    .directory_state
                    .commit_directory(entry)
                    .await?;
            } else {
                cold_rows.push(row_projection(&session, &agent));
                seed.session_upserts.append(&mut entry.session_upserts);
                seed.agent_upserts.append(&mut entry.agent_upserts);
            }
        }
        let identity = crate::AgentThreadIdentity {
            session_id: pl_protocol::SessionId::new("ledger-session")?,
            agent_id: pl_protocol::AgentId::new("ledger-agent")?,
            thread_id: pl_protocol::ThreadId::new("ledger-thread")?,
            parent_agent_id: None,
        };
        let (entry, _, _) = DirectoryDelta::register_session_with_identity(
            SessionDirectoryUpsert {
                session_id: identity.session_id.to_string(),
                workspace_id: &project.id,
                title: "Target observation",
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                workspace_path: workspace.to_string_lossy().into_owned(),
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            },
            identity.clone(),
            crate::studio::unix_seconds(),
        )?;
        runtime
            .workspaces
            .directory_state
            .commit_directory(entry)
            .await?;

        let target = identity.thread_id.as_str();
        let mut pins = vec![
            runtime
                .session_commands
                .domain
                .residency()
                .pin_many([target.to_owned()]),
        ];
        let owner = runtime.ensure_thread_owner(target).await?;
        let mut owners = vec![owner.clone()];
        for _ in 1..active {
            let other = runtime
                .create_thread(&other_project.id, "Other observation")
                .await?;
            pins.push(
                runtime
                    .session_commands
                    .domain
                    .residency()
                    .pin_many([other.id.clone()]),
            );
            owners.push(runtime.ensure_thread_owner(&other.id).await?);
        }
        for host in &owners {
            let mut updates = host.subscribe();
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    let snapshot = updates.next_shared().await.context("owner closed")?;
                    if snapshot.runtime_bundle.revision > 1 {
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            })
            .await??;
            host.flush().await?;
        }
        // Unopened cold sessions need their catalog records and indexed rows, not
        // thousands of physical manifests. Keep them Native so the measured owner
        // update still sees the full historical directory at each scale.
        runtime
            .store
            .product()
            .catalog()
            .apply_delta(seed, crate::studio::unix_seconds())
            .await?;
        runtime
            .workspaces
            .directory_state
            .apply_thread_delta(cold_rows, vec![])
            .await?;
        runtime.thread_observations.synchronize(None).await?;
        let feed = runtime.open_conversation_feed(target, 8).await?;
        let expected_owner_revision = owner.snapshot_shared().observation_revision;
        assert_eq!(feed.session_meta_snapshot().usage.totals.inference_count, 0);
        let observations = runtime.thread_observations.observations_for_test(None);
        assert_eq!(observations.len(), active);
        let (_, target_observation) = observations
            .iter()
            .find(|(id, _)| id == target)
            .context("target projection worker")?;
        let target_passes = || {
            target_observation
                .probe()
                .projection_passes
                .load(Ordering::Relaxed)
        };
        let passes = || {
            observations
                .iter()
                .filter(|(id, _)| id != target)
                .map(|(_, observation)| {
                    (
                        observation
                            .probe()
                            .projection_passes
                            .load(Ordering::Relaxed),
                        observation.probe().display_passes.load(Ordering::Relaxed),
                    )
                })
                .collect::<Vec<_>>()
        };
        let others_before = passes();
        let target_before = target_passes();
        let calls = runtime.statistics_service().calls();
        let sink = calls.native_call_sink_for_agent(
            target,
            target,
            None,
            Some(CallIdentity::new(
                CallAgentKey::new(identity.session_id.as_str(), identity.agent_id.as_str())?,
                "target-observation-fixture",
            )?),
        );
        sink.try_admit_receipt(native_call_fixture("observation-ledger", 12, 0.25)?)?;
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let frame = feed
                    .next_event()
                    .await
                    .context("target observation ended")?;
                if let crate::timeline::ConversationEvent::SessionMeta(meta) = frame
                    && meta.usage.totals.inference_count == 1
                {
                    assert_eq!(meta.usage.totals.total_tokens, 14);
                    break;
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        assert_eq!(
            owner.snapshot_shared().observation_revision,
            expected_owner_revision
        );
        assert_eq!(
            passes(),
            others_before,
            "history={history}, active={active}"
        );
        assert_eq!(
            target_passes(),
            target_before,
            "display must not run reliable handoff"
        );
        assert_eq!(
            runtime
                .session_commands
                .domain
                .table()
                .observed_threads()
                .len(),
            active
        );
        feed.close().await;
        {
            runtime.store.history("cold-0").await?.close().await?;
            for _ in 0..2 {
                for id in [target, "cold-0"] {
                    let feed = runtime.open_conversation_feed(id, 8).await?;
                    if id == "cold-0" {
                        assert!(!feed.session_meta_snapshot().execution_present);
                    }
                    let close = feed.close_handle();
                    feed.close().await;
                    assert!(close.is_closed());
                }
            }
            assert_eq!(
                runtime
                    .session_commands
                    .domain
                    .table()
                    .observed_threads()
                    .len(),
                active
            );
            assert!(
                runtime
                    .thread_observations
                    .observations_for_test(Some("cold-0"))
                    .is_empty()
            );
        }
        drop(pins);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let requests = endpoint.finish().await;
    result?;
    shutdown?;
    requests?;
    Ok(())
}

#[tokio::test]
async fn source_selection_follows_a_replaced_observation_without_reading_current() -> Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let temporary = tempfile::tempdir()?;
        let home = temporary.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temporary.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&workspace).await?;
        let thread = runtime
            .create_thread(&project.id, "replaced observer")
            .await?;
        let original = runtime.ensure_thread_owner(&thread.id).await?;
        runtime.synchronize_thread_observation(&thread.id).await?;
        let selected = CancellationToken::new();
        let resume = CancellationToken::new();
        runtime
            .thread_observations
            .pause_source_selection_for_test(selected.clone(), resume.clone());
        let opening = runtime.open_conversation_feed(&thread.id, 8);
        tokio::pin!(opening);
        tokio::select! {
            result = &mut opening => panic!("source selection did not pause: {}", result.is_ok()),
            () = selected.cancelled() => {},
        }

        // The reader retains the old observation, but this does not block normal close/restart.
        runtime
            .require_session(&thread.id)?
            .close(&thread.id)
            .await?;
        let replacement = runtime.ensure_thread_owner(&thread.id).await?;
        assert_ne!(original.runtime_epoch(), replacement.runtime_epoch());
        runtime.synchronize_thread_observation(&thread.id).await?;
        runtime
            .store
            .conversation_store(&thread.id)
            .await?
            .flush_current(replacement.runtime_epoch())
            .await?;
        let path = runtime
            .store
            .product()
            .registered_session_paths(&thread.id)?
            .context_database();
        let original = tokio::fs::read(&path).await?;
        tokio::fs::write(&path, b"invalid current after replacement is ready").await?;
        resume.cancel();

        let opened = opening.await;
        tokio::fs::write(&path, original).await?;
        let result = match opened {
            Ok(feed) => {
                let actual = feed.session_meta_snapshot().owner_epoch;
                feed.close().await;
                anyhow::ensure!(actual == replacement.runtime_epoch().to_string());
                Ok(())
            }
            Err(error) => Err(error.context("ready replacement must not read the cold checkpoint")),
        };
        runtime.shutdown_runtime().await?;
        result
    })
    .await?
}

/// Hold the Store's existing initializer, so the real observer has registered but cannot publish.
/// No worker is replaced: failure, retry, Current cleanup and publication use production paths.
#[tokio::test]
async fn source_wait_reports_initialization_failure_and_preserves_its_owner_identity() -> Result<()>
{
    let temporary = tempfile::tempdir()?;
    let home = temporary.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temporary.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let thread = runtime
        .create_thread(&project.id, "initializing observation")
        .await?;
    runtime.shutdown_runtime().await?;
    drop(runtime);
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let conversation = runtime.store.conversation_store(&thread.id).await?;
    let release = CancellationToken::new();
    let fail = Arc::new(AtomicBool::new(true));
    let preparing = conversation.initialize_projection_for_test(Arc::new({
        let release = release.clone();
        let fail = fail.clone();
        let sessions = runtime.session_commands.domain.table().clone();
        let store = runtime.store.clone();
        let thread = thread.clone();
        move || {
            let (release, fail, sessions, store, thread) = (
                release.clone(),
                fail.clone(),
                sessions.clone(),
                store.clone(),
                thread.clone(),
            );
            Box::pin(async move {
                release.cancelled().await;
                anyhow::ensure!(
                    !fail.load(Ordering::Acquire),
                    "injected observation preparation failure"
                );
                let handle = sessions
                    .holding(&thread.id)
                    .and_then(|session| session.observed_thread(&thread.id))
                    .context("original execution must remain resident")?;
                let history = store.history(&thread.id).await?;
                let mut projection = LiveProjection::new();
                projection
                    .bind_execution(handle.runtime_epoch(), history.database_id().to_owned())?;
                projection.restore_current()?;
                Ok(projection)
            })
        }
    }));
    tokio::pin!(preparing);
    assert!(poll!(preparing.as_mut()).is_pending());
    let owner = runtime.ensure_thread_owner(&thread.id).await?;
    let slot = runtime.thread_observations.observation_slot(&thread.id);
    let mut source = slot.subscribe_source();
    let conversations = runtime.thread_observations.conversation_source();
    let pending = conversations.ready_source(&thread.id, &mut source);
    tokio::pin!(pending);
    assert!(
        poll!(pending.as_mut()).is_pending(),
        "initializing execution must not become a cold read"
    );
    assert!(
        slot.presentation_source().is_none(),
        "unprepared source must stay private"
    );
    release.cancel();
    assert!(preparing.await.is_err());
    let error = tokio::time::timeout(std::time::Duration::from_secs(10), pending)
        .await?
        .expect_err("initialization failure must end the reader wait");
    assert!(format!("{error:#}").contains("injected observation preparation failure"));
    assert_eq!(owner.snapshot().lifecycle, ThreadLifecycle::Closed);

    fail.store(false, Ordering::Release);
    // An explicit synchronization already owns retry semantics; a page never initiates retries.
    let observation = runtime
        .thread_observations
        .observations_for_test(Some(&thread.id))
        .pop()
        .unwrap()
        .1;
    let mut progress = observation.progress();
    // Synchronize requests the retry; completion is checked on that same worker below.
    let _previous_failure = observation.synchronize(&thread.id).await;
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if progress.borrow_and_update().initialized {
                break;
            }
            progress.changed().await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    let feed = runtime.open_conversation_feed(&thread.id, 8).await?;
    let meta = feed.session_meta_snapshot();
    assert_eq!(meta.owner_epoch, owner.runtime_epoch().to_string());
    assert_eq!(
        runtime.thread_session_meta(&thread.id).await?.owner_epoch,
        meta.owner_epoch
    );
    feed.close().await;
    assert!(
        runtime
            .require_session(&thread.id)?
            .observed_thread(&thread.id)
            .unwrap()
            .same_instance(&owner)
    );

    // Closing outward delivery rejects even a prepared source, without taking execution ownership.
    runtime.thread_observations.close_deliveries();
    assert!(
        runtime
            .thread_observations
            .conversation_source()
            .ready_source(&thread.id, &mut slot.subscribe_source())
            .await
            .is_err()
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn closing_delivery_ends_an_initialization_wait() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let home = temporary.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temporary.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let thread = runtime
        .create_thread(&project.id, "cancel observation wait")
        .await?;
    runtime.shutdown_runtime().await?;
    drop(runtime);
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let conversation = runtime.store.conversation_store(&thread.id).await?;
    let preparing =
        conversation.initialize_projection_for_test(Arc::new(|| Box::pin(std::future::pending())));
    tokio::pin!(preparing);
    assert!(poll!(preparing.as_mut()).is_pending());
    runtime.ensure_thread_owner(&thread.id).await?;
    let slot = runtime.thread_observations.observation_slot(&thread.id);
    let mut source = slot.subscribe_source();
    let conversations = runtime.thread_observations.conversation_source();
    let pending = conversations.ready_source(&thread.id, &mut source);
    tokio::pin!(pending);
    assert!(poll!(pending.as_mut()).is_pending());
    runtime.thread_observations.close_deliveries();
    let error = tokio::time::timeout(std::time::Duration::from_secs(10), pending)
        .await?
        .expect_err("delivery cancellation must end the wait");
    assert!(error.to_string().contains("delivery closed"));
    // Delete has its own cancellation/join path, including an initializer that never completes.
    runtime
        .delete_thread("cancel-initializer".into(), thread.id.clone())
        .await?;
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn closing_thread_with_synchronized_live_observation_closes_bus_and_finishes_cleanly()
-> Result<()> {
    let stage = std::cell::Cell::new("configure fixture");
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let temporary = tempfile::tempdir()?;
        let home = temporary.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temporary.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        stage.set("initialize runtime");
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        stage.set("open project");
        let project = runtime.open_project(&workspace).await?;
        stage.set("create thread");
        let thread = runtime
            .create_thread(&project.id, "close synchronized observer")
            .await?;
        stage.set("ensure thread owner");
        let _owner = runtime.ensure_thread_owner(&thread.id).await?;
        stage.set("synchronize observation");
        runtime.synchronize_thread_observation(&thread.id).await?;
        let observation = runtime
            .thread_observations
            .observations_for_test(Some(&thread.id))
            .pop()
            .expect("synchronized observation")
            .1;
        assert!(
            runtime
                .thread_observations
                .presentation_source(&thread.id)
                .is_some()
        );
        let feed = runtime.open_conversation_feed(&thread.id, 8).await?;
        let close = feed.close_handle();
        assert!(!close.is_closed());
        stage.set("close session");
        runtime
            .require_session(&thread.id)?
            .close(&thread.id)
            .await?;
        assert!(observation.progress().borrow().finished);
        assert!(
            !close.is_closed(),
            "retiring execution must preserve the independent cold History reader"
        );
        assert!(
            runtime
                .thread_observations
                .presentation_source(&thread.id)
                .is_none(),
            "draining observation must retire its registered presentation source"
        );
        feed.close().await;
        assert!(close.is_closed());
        stage.set("shutdown runtime");
        runtime.shutdown_runtime().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|elapsed| anyhow::Error::new(elapsed).context(stage.get()))?
}
