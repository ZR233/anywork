//! Real collaboration paths; only the external ACP peer is replaced.
use crate::acp_transport_fixture::AcpTransportFixture as Fixture;
use crate::session::{SessionRuntime, StudioAgentHost};
use crate::studio::runtime::discovery_fixture;
use crate::{AcpOpenIntent, OpenAcpSessionRequest};
use anyhow::{Context, Result};
use futures::FutureExt;
use pl_tool::collaboration::control::AgentCallContext;
use pl_tool::collaboration::thread::{AgentControlHost, AgentMessage, AgentSpawn};
use std::sync::Arc;
use std::time::Duration;

async fn peer_opening(fixture: &Fixture) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !tokio::fs::try_exists(fixture.home.path().join("opening")).await? {
            tokio::task::yield_now().await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

async fn wait_for_acknowledged_report(
    resources: &super::AcpResources,
    sequence: u64,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !resources.parent_report_acknowledged_for_test(sequence) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .with_context(|| {
        format!(
            "parent did not acknowledge report {sequence}: {:?}",
            resources.delivery_error()
        )
    })
}

fn hold_peer_open(fixture: &Fixture) -> Result<()> {
    for name in ["opening", "release"] {
        let path = fixture.home.path().join(name);
        if path.exists() {
            std::fs::remove_file(path)?;
        }
    }
    std::fs::write(fixture.home.path().join("mode"), "load-hold")?;
    Ok(())
}

async fn rename_during_open(
    fixture: &Fixture,
    caller: &crate::AgentThreadIdentity,
    title: &str,
) -> Result<()> {
    fixture
        .runtime
        .rename_thread(
            format!("rename-{title}"),
            caller.thread_id.to_string(),
            title.into(),
        )
        .await?;
    std::fs::write(fixture.home.path().join("release"), "release")?;
    std::fs::write(fixture.home.path().join("mode"), "replay")?;
    Ok(())
}

fn session_unchanged(
    fixture: &Fixture,
    caller: &crate::AgentThreadIdentity,
    title: &str,
    delegation: crate::DelegationSettings,
) -> Result<()> {
    let sessions = fixture.runtime.store.product().catalog().sessions();
    let sessions = sessions
        .iter()
        .filter(|session| session.workspace_id == fixture.workspace.id)
        .collect::<Vec<_>>();
    assert_eq!(
        sessions.len(),
        1,
        "a child must not create a second Session"
    );
    let session = sessions[0];
    assert_eq!(session.session_id, caller.session_id.as_str());
    assert_eq!(session.root_agent_id, caller.agent_id.as_str());
    assert_eq!(
        session.title, title,
        "child publication overwrote a concurrent root title"
    );
    assert_eq!(session.delegation_mode, delegation.mode);
    assert_eq!(session.delegation_preference, delegation.preference);
    Ok(())
}

async fn native_inbox_report(
    runtime: &crate::studio::StudioRuntime,
    caller: &crate::AgentThreadIdentity,
    child: &crate::AgentThreadIdentity,
    resources: &super::AcpResources,
    completed: &pl_acp::session::Completed,
) -> Result<String> {
    let expected_id = format!(
        "studio.acp.{}:{}:{}:{}",
        child.agent_id.as_str().len(),
        child.agent_id,
        resources.generation,
        completed.completion_sequence
    );
    let response = completed
        .result
        .as_ref()
        .map_err(|error| anyhow::anyhow!("ACP completion failed: {error}"))?;
    let status_text = serde_json::to_value(response.stop_reason)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{:?}", response.stop_reason));
    let content_state = if completed.truncated {
        "incomplete"
    } else if completed.summary.is_empty() {
        "empty"
    } else {
        "complete"
    };
    let body = if completed.truncated && completed.summary.is_empty() {
        "（ACP 终态采集不完整；未能安全恢复全文）".to_owned()
    } else if completed.truncated {
        format!(
            "{}\n\n（ACP 既有终态采集不完整；未能安全恢复全文）",
            completed.summary
        )
    } else if completed.summary.is_empty() {
        "（ACP 终态无文本内容）".to_owned()
    } else {
        completed.summary.clone()
    };
    let text = serde_json::to_string(&serde_json::json!({
        "agentId": child.agent_id, "backend": "acp", "generation": resources.generation,
        "run": {"instance": completed.run.instance, "sequence": completed.run.sequence},
        "completionSequence": completed.completion_sequence,
        "runRef": crate::session::run_ref::acp(&resources.generation, completed.run.instance, completed.run.sequence),
        "result": response,
        "summary": completed.summary, "truncated": completed.truncated,
    }))?;
    let context_text = format!(
        "[child_report] childId={} backend=acp runInstance={} runSequence={} generation={} completionSequence={} reportRef={} status={} contentState={}{} runRef={}\n\n{}",
        child.agent_id,
        completed.run.instance,
        completed.run.sequence,
        resources.generation,
        completed.completion_sequence,
        expected_id,
        status_text,
        content_state,
        if completed.truncated {
            " truncated=true"
        } else {
            ""
        },
        crate::session::run_ref::acp(
            &resources.generation,
            completed.run.instance,
            completed.run.sequence
        ),
        body
    );
    let expected = any_agent::thread::inbox::ThreadMessage {
        kind: any_agent::context::AgentMessageKind::Report,
        id: expected_id.clone(),
        source_id: format!("agent:{}", child.thread_id),
        payload: any_agent::context::OpaquePayload::text(text),
        context: vec![any_agent::context::ContextContent::Text {
            text: context_text.into(),
        }],
    };
    let parent = runtime
        .ensure_thread_owner(caller.thread_id.as_str())
        .await?;
    let mut changes = parent.subscribe();
    // ACP completion reaches the Native recipient's ordinary inbox. A child report has no
    // public parent-message original: verify its actual acceptance, even if already consumed.
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(snapshot) = changes.next().await {
            let pending = snapshot
                .inbox
                .iter()
                .filter(|entry| entry.message.id == expected_id)
                .collect::<Vec<_>>();
            let consumed = snapshot
                .consumed_message_identities
                .iter()
                .filter(|entry| entry.id == expected_id)
                .collect::<Vec<_>>();
            if pending.is_empty() && consumed.is_empty() {
                continue;
            }
            assert_eq!(
                pending.len() + consumed.len(),
                1,
                "duplicate stable ACP report"
            );
            if let Some(record) = pending.first() {
                assert_eq!(record.message, expected);
                assert!(record.sequence > 0);
            } else {
                assert_eq!(consumed[0].digest, expected.digest());
                assert!(consumed[0].sequence > 0);
            }
            return Ok::<_, anyhow::Error>(expected_id);
        }
        anyhow::bail!("Native recipient closed before accepting the ACP result")
    })
    .await
    .context("Native inbox did not accept the exact ACP result")?
}

async fn close_fixture(fixture: &Fixture, result: std::thread::Result<Result<()>>) -> Result<()> {
    close_runtime(&fixture.runtime, &fixture.workspace.id, result).await
}

async fn close_runtime(
    runtime: &crate::studio::StudioRuntime,
    workspace: &str,
    result: std::thread::Result<Result<()>>,
) -> Result<()> {
    let cleanup = runtime.shutdown_runtime().await.map(|_| ());
    if cleanup.is_err() {
        // A storage failure remains a test failure, but cannot leave the peer process behind.
        for owner in runtime.session_commands.domain.table().resident_sessions() {
            for id in owner.acp_roots_for_workspace(workspace) {
                if let Some(resources) = owner.resident_acp(&id)? {
                    let _ = resources.close().await;
                }
            }
            let _ = owner.close_session().await;
        }
    }
    match result {
        Ok(Ok(())) => cleanup.context("mixed fixture runtime shutdown"),
        Ok(Err(error)) => match cleanup {
            Ok(()) => Err(error),
            Err(cleanup) => {
                Err(error.context(format!("runtime shutdown also failed: {cleanup:#}")))
            }
        },
        Err(panic) => {
            let _ = cleanup;
            std::panic::resume_unwind(panic)
        }
    }
}

fn call(
    _host: &StudioAgentHost,
    caller: &crate::AgentThreadIdentity,
    id: &str,
) -> AgentCallContext {
    AgentCallContext {
        caller: caller.agent_id.clone(),
        call_id: id.into(),
        cancellation: Default::default(),
    }
}

async fn acp_parent_report(
    owner: &SessionRuntime,
    caller: &crate::AgentThreadIdentity,
    cursor: Option<String>,
) -> Result<(String, serde_json::Value, serde_json::Value)> {
    let resources = owner
        .resident_acp(caller.thread_id.as_str())?
        .context("ACP parent resources")?;
    let core = resources
        .program_owner
        .get()
        .context("ACP parent program owner")?;
    let batch = core
        .observe_next_event(
            cursor,
            tokio::time::Instant::now() + Duration::from_secs(20),
            tokio_util::sync::CancellationToken::new(),
        )
        .await?;
    let event = batch
        .events
        .into_iter()
        .next()
        .context("expected delivered event on ACP parent stream")?;
    let body_text = if let Some(reference) = event["messageRef"].as_str() {
        core.read_external_event(reference, tokio_util::sync::CancellationToken::new())
            .await?
            .payload
            .content()
            .to_owned()
    } else {
        event["payloadPreview"]
            .as_str()
            .context("ACP parent event payloadPreview")?
            .to_owned()
    };
    Ok((batch.cursor, event, serde_json::from_str(&body_text)?))
}

fn save_profile(fixture: &Fixture) -> Result<()> {
    save_profile_for_workspace(fixture, crate::AgentWorkspaceMode::Directory)
}

fn save_profile_for_workspace(
    fixture: &Fixture,
    workspace_mode: crate::AgentWorkspaceMode,
) -> Result<()> {
    fixture.runtime.settings().save_user_agent_profile(
        "save-acp-child".into(),
        None,
        "acp-child",
        &crate::config::UserAgentProfile {
            enabled: true,
            display_name: "ACP child".into(),
            description: "Ordinary ACP task".into(),
            when_to_use: "External coding task".into(),
            binding: crate::AgentBinding::Acp(crate::AcpAgentConfig {
                account_id: "business-peer".into(),
            }),
            workspace_mode,
        },
    )?;
    Ok(())
}

fn program_catalog_contains_evaluate(
    registrations: &[any_agent::tool::opaque::Registration],
) -> bool {
    registrations
        .iter()
        .any(|registration| registration.tool_id() == "evaluate_agent")
}

fn program_catalog_evaluate_is_serial_program(
    registrations: &[any_agent::tool::opaque::Registration],
) -> bool {
    registrations.iter().any(|registration| {
        registration.tool_id() == "evaluate_agent"
            && matches!(
                registration.exposure(),
                any_agent::tool::opaque::ToolExposure::Program { parallel: false }
            )
    })
}

#[tokio::test]
async fn acp_program_catalog_evaluation_visibility_tracks_root_native_capability() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let result = std::panic::AssertUnwindSafe(async {
        save_profile(&fixture)?;
        use pl_model::config::{AccountConfig, AccountId};
        use pl_model::model::ModelDefinition;
        let account_id = AccountId::new("catalog-native")?;
        let current = fixture.runtime.config_runtime.read()?;
        fixture
            .runtime
            .config_runtime
            .update(current.revision, |config| {
                let mut config = config.clone();
                config.models.accounts.insert(
                    account_id.clone(),
                    AccountConfig::from_explicit_models(
                        pl_model::protocol::providers::openai::compatible_endpoint(
                            "Catalog Native",
                            "http://127.0.0.1:9",
                        ),
                        vec![ModelDefinition::compatible("catalog-native-model")],
                    ),
                );
                Ok(config)
            })?;
        fixture.runtime.settings().save_user_agent_profile(
            "save-native-child".into(),
            None,
            "native-child",
            &crate::config::UserAgentProfile {
                enabled: true,
                display_name: "Native child".into(),
                description: "Ordinary native task".into(),
                when_to_use: "Native work".into(),
                workspace_mode: crate::AgentWorkspaceMode::Directory,
                binding: crate::AgentBinding::Native(crate::NativeAgentConfig {
                    route: Some(crate::NewThreadModelRoute {
                        account_id: account_id.to_string(),
                        model_id: "catalog-native-model".into(),
                        effort: None,
                    }),
                    system_instructions: Some("Execute Native work.".into()),
                }),
            },
        )?;
        let (owner, caller, host) = host(&fixture, false).await?;
        let registrations =
            crate::studio::runtime::acp_host_mcp::program_catalog(Arc::new(host.clone()), None)
                .await?;
        anyhow::ensure!(
            program_catalog_contains_evaluate(&registrations),
            "ACP root with an enabled Native Profile must publish evaluate_agent"
        );
        anyhow::ensure!(
            program_catalog_evaluate_is_serial_program(&registrations),
            "present evaluate_agent must use Program exposure with parallel=false"
        );

        let root_resources = owner
            .resident_acp(caller.thread_id.as_str())?
            .context("ACP root resources")?;
        let root_host = host.clone();

        let (identity, resources, _) =
            spawn_child(&fixture, &owner, &caller, &root_host, false).await?;
        let child_profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
        let child_host =
            owner.acp_agent_host(&identity, &resources, &child_profiles, host.delegation())?;
        let registrations =
            crate::studio::runtime::acp_host_mcp::program_catalog(Arc::new(child_host), None)
                .await?;
        anyhow::ensure!(
            !program_catalog_contains_evaluate(&registrations),
            "non-root ACP child without Native children must not publish evaluate_agent"
        );
        anyhow::ensure!(
            !program_catalog_evaluate_is_serial_program(&registrations),
            "absent evaluate_agent must not have Program exposure"
        );
        let input = crate::AgentEvaluationInput {
            expected_turn_id: "not-used-for-rejected-non-root".into(),
            expected_revision: 0,
            task_category: crate::AgentTaskCategory::General,
            outcome: crate::AgentEvaluationOutcome::NotRated,
            quality: None,
            instruction_following: None,
            comment: "negative authorization case".into(),
        };
        anyhow::ensure!(
            owner
                .evaluate_agent(
                    identity.thread_id.to_string(),
                    crate::EvaluateAgentRequest {
                        target: identity.thread_id.to_string(),
                        evaluation: input.clone(),
                    },
                )
                .await
                .is_err(),
            "non-root ACP child must not evaluate"
        );
        anyhow::ensure!(
            owner
                .evaluate_agent(
                    caller.thread_id.to_string(),
                    crate::EvaluateAgentRequest {
                        target: identity.thread_id.to_string(),
                        evaluation: input.clone(),
                    },
                )
                .await
                .is_err(),
            "ACP root must not independently evaluate an ACP child"
        );
        let rejected = root_host
            .close(
                call(&root_host, &caller, "close-acp-with-evaluation"),
                identity.agent_id.as_str(),
                pl_tool::collaboration::thread::AgentCloseOptions {
                    force: false,
                    evaluation: pl_tool::collaboration::thread::CloseEvaluation::Record(
                        input.clone(),
                    ),
                },
            )
            .await;
        anyhow::ensure!(rejected.is_err(), "ACP child evaluation must be rejected");
        let closed = root_host
            .close(
                call(&root_host, &caller, "close-acp-without-evaluation"),
                identity.agent_id.as_str(),
                pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
            )
            .await?;
        anyhow::ensure!(closed.error.is_none(), "{closed:?}");

        root_resources.cancel();
        anyhow::ensure!(
            owner
                .evaluate_agent(
                    caller.thread_id.to_string(),
                    crate::EvaluateAgentRequest {
                        target: identity.thread_id.to_string(),
                        evaluation: input,
                    },
                )
                .await
                .is_err(),
            "cancelled ACP root must not evaluate"
        );
        Ok(())
    })
    .catch_unwind()
    .await;
    close_fixture(&fixture, result).await
}

#[tokio::test]
async fn acp_root_without_native_profile_does_not_publish_evaluate_agent() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let result = std::panic::AssertUnwindSafe(async {
        save_profile(&fixture)?;
        let (_, _, host) = host(&fixture, false).await?;
        let registrations = crate::studio::runtime::acp_host_mcp::program_catalog(
            Arc::new(host),
            None,
        )
        .await?;
        anyhow::ensure!(
            !program_catalog_contains_evaluate(&registrations),
            "ACP root without Native profiles or existing Native children must not publish evaluate_agent"
        );
        Ok(())
    })
    .catch_unwind()
    .await;
    close_fixture(&fixture, result).await
}

async fn host(
    fixture: &Fixture,
    native: bool,
) -> Result<(SessionRuntime, crate::AgentThreadIdentity, StudioAgentHost)> {
    host_with_model(fixture, native, None).await
}

async fn host_with_model(
    fixture: &Fixture,
    native: bool,
    model: Option<crate::config::StudioConfig>,
) -> Result<(SessionRuntime, crate::AgentThreadIdentity, StudioAgentHost)> {
    let profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
    if native {
        let current = fixture.runtime.config_runtime.read()?;
        fixture
            .runtime
            .config_runtime
            .update(current.revision, |config| {
                let mut config = config.clone();
                if let Some(model) = model {
                    config.models = model.models;
                    config.mode_model_routes = model.mode_model_routes;
                } else {
                    for account in config.models.accounts.values_mut() {
                        account.bearer_token = Some("isolated-unused-fixture-token".into());
                        account.bearer_token_env = None;
                        account.base_url = "http://127.0.0.1:9".into();
                    }
                }
                Ok(config)
            })?;
        let root = fixture
            .runtime
            .create_thread(&fixture.workspace.id, "Native root")
            .await?;
        let thread = fixture.runtime.ensure_thread_owner(&root.id).await?;
        let owner = fixture
            .runtime
            .session_of(&root.id)
            .context("Native owner")?;
        let identity = fixture
            .runtime
            .workspaces
            .directory_state
            .agent_execution_identity(&root.id)
            .context("Native identity")?
            .0;
        let resources = owner.native_resources(&thread)?;
        let selection =
            crate::studio::delegation::saved(&thread.snapshot())?.context("Native delegation")?;
        let host = owner.native_agent_host(&identity, &resources, &profiles, selection)?;
        Ok((owner, identity, host))
    } else {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        let owner = fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(open.target.session_id)?)
            .context("ACP owner")?;
        let identity = owner
            .acp_identity(&open.target.thread_id)
            .context("ACP identity")?;
        let resources = owner
            .resident_acp(&open.target.thread_id)?
            .context("ACP resources")?;
        let host = owner.acp_agent_host(
            &identity,
            &resources,
            &profiles,
            fixture.runtime.config_runtime.read()?.config.delegation,
        )?;
        Ok((owner, identity, host))
    }
}

async fn completion(
    resources: &Arc<super::AcpResources>,
    after: u64,
) -> Result<pl_acp::session::Completed> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let session = resources.session()?;
        let mut changed = session.completion_changes();
        loop {
            if let Some(completed) = session.snapshot().await?.last_completed
                && completed.completion_sequence > after
            {
                return Ok(completed);
            }
            changed.changed().await?;
        }
    })
    .await
    .context("wait for the next ACP completion")?
}

fn rebuild_native_parent_and_restore_child<'a>(
    fixture: &'a Fixture,
    caller: &'a crate::AgentThreadIdentity,
    child: &'a crate::AgentThreadIdentity,
    old_generation: String,
    old_message_id: String,
) -> futures::future::BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        use crate::studio::{StudioHostKind, StudioRuntime, StudioRuntimeOptions};

        fixture
            .runtime
            .shutdown_runtime()
            .await
            .context("shut down original runtime before reconstruction")?;
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(fixture.home.path().join("studio")),
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::desktop()
        })
        .await
        .context("reload original mixed StudioRuntime")?;
        let result = std::panic::AssertUnwindSafe(async {
            let parent = runtime
                .ensure_thread_owner(caller.thread_id.as_str())
                .await
                .context("restore Native parent from mixed public directory")?;
            let owner = runtime
                .session_of(caller.thread_id.as_str())
                .context("reconstructed Native parent owner")?;
            let resources = owner.native_resources(&parent)?;
            let profiles = runtime.config_runtime.agent_profiles_snapshot()?;
            let selection = crate::studio::delegation::saved(&parent.snapshot())?
                .context("reconstructed parent delegation")?;
            let host = owner.native_agent_host(caller, &resources, &profiles, selection)?;
            let restored_identity = runtime
                .workspaces
                .directory_state
                .member_identity(&caller.session_id, &child.agent_id)
                .context("reconstructed public child identity")?;
            assert_eq!(restored_identity.thread_id, child.thread_id);
            assert_eq!(
                restored_identity.parent_agent_id.as_ref(),
                Some(&caller.agent_id)
            );
            assert!(owner.resident_acp(child.thread_id.as_str())?.is_none());
            let accepted = host
                .send(
                    call(&host, caller, "runtime-rebuilt-send"),
                    AgentMessage {
                        id: "after-runtime-reconstruction".into(),
                        target: child.agent_id.to_string(),
                        message: "task after full runtime reconstruction".into(),
                    },
                )
                .await
                .context("restore ACP child after full runtime reconstruction")?;
            assert!(accepted.sequence.is_none());
            let restored = owner
                .resident_acp(child.thread_id.as_str())?
                .context("ACP child restored by original send owner")?;
            assert_ne!(restored.generation, old_generation);
            let completed = completion(&restored, 0).await?;
            assert_eq!(completed.completion_sequence, 1);
            let new_message_id =
                native_inbox_report(&runtime, caller, child, &restored, &completed).await?;
            assert_ne!(new_message_id, old_message_id);
            let closed = host
                .close(
                    call(&host, caller, "close-rebuilt-child"),
                    child.agent_id.as_str(),
                    pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
                )
                .await?;
            assert!(closed.error.is_none(), "{closed:?}");
            assert!(closed.agents[0].execution_closed);
            assert!(closed.agents[0].worktree_cleanup.is_terminal());
            assert!(owner.resident_acp(child.thread_id.as_str())?.is_none());
            assert!(owner.observed_thread(caller.thread_id.as_str()).is_some());
            Ok(())
        })
        .catch_unwind()
        .await;
        close_runtime(&runtime, &fixture.workspace.id, result).await
    })
}

async fn with_mixed_root(
    native: bool,
    check: impl for<'a> FnOnce(
        &'a Fixture,
        SessionRuntime,
        crate::AgentThreadIdentity,
        StudioAgentHost,
    ) -> futures::future::BoxFuture<'a, Result<()>>,
) -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let scenario = async {
        save_profile(&fixture)?;
        // Native preparation has a deep future. Keep it out of the combined fixture layout.
        let (owner, caller, host) = Box::pin(host(&fixture, native)).await?;
        check(&fixture, owner, caller, host).await
    };
    let result = std::panic::AssertUnwindSafe(scenario).catch_unwind().await;
    close_fixture(&fixture, result)
        .await
        .with_context(|| format!("mixed ACP child, native caller={native}"))
}

fn assert_root_resident(owner: &SessionRuntime, caller: &crate::AgentThreadIdentity, native: bool) {
    if native {
        assert!(
            owner.observed_thread(caller.thread_id.as_str()).is_some(),
            "closing child also closed Native root"
        );
    } else {
        assert!(
            owner.acp_identity(caller.thread_id.as_str()).is_some(),
            "closing child also closed ACP root"
        );
    }
}

async fn spawn_child(
    fixture: &Fixture,
    owner: &SessionRuntime,
    caller: &crate::AgentThreadIdentity,
    host: &StudioAgentHost,
    rename_while_opening: bool,
) -> Result<(
    crate::AgentThreadIdentity,
    Arc<super::AcpResources>,
    pl_acp::session::Completed,
)> {
    if rename_while_opening {
        hold_peer_open(fixture)?;
    }
    let spawning = host.spawn(call(host, caller, "spawn"), serde_json::from_value::<AgentSpawn>(
        serde_json::json!({"profileId":"acp-child","taskSummary":"Do the task","message":"first task"})
    )?);
    tokio::pin!(spawning);
    if rename_while_opening {
        tokio::select! {
            result = &mut spawning => anyhow::bail!("spawn settled before peer open gate: {result:?}"),
            result = peer_opening(fixture) => result?,
        }
        rename_during_open(fixture, caller, "during-new-child").await?;
    }
    let result = spawning.await?;
    assert!(result.receipt.model.is_none());
    assert!(result.receipt.message_sequence.is_none());
    assert!(
        result.receipt.message_accepted,
        "{:?}",
        result.message_error
    );
    let agent = crate::AgentId::new(result.receipt.agent_id)?;
    let identity = fixture
        .runtime
        .workspaces
        .directory_state
        .member_identity(&caller.session_id, &agent)
        .context("child identity")?;
    assert_eq!(identity.parent_agent_id.as_ref(), Some(&caller.agent_id));
    assert!(
        owner.observed_thread(identity.thread_id.as_str()).is_none(),
        "ACP cannot create a fake Native Thread"
    );
    let resources = owner
        .resident_acp(identity.thread_id.as_str())?
        .context("ACP child resources")?;
    let first = completion(&resources, 0).await?;
    assert_eq!(first.summary, "actual answer");
    assert_eq!(first.completion_sequence, 1);
    Ok((identity, resources, first))
}

#[tokio::test]
async fn native_catalog_keeps_existing_agent_controls_after_dispatch_is_disabled() -> Result<()> {
    use discovery_fixture::Probe;

    let fixture = Fixture::new("replay").await?;
    let mut provider = pl_provider_fixture::FixtureServer::start(Vec::new()).await?;
    let scenario = async {
        save_profile(&fixture)?;
        let config = discovery_fixture::configuration(&provider)?;
        let (owner, caller, host) = Box::pin(host_with_model(&fixture, true, Some(config))).await?;
        let runtime = &fixture.runtime;
        let thread = owner
            .observed_thread(caller.thread_id.as_str())
            .context("Native root")?;
        let controls = [
            "list_agents",
            "send_message",
            "interrupt_agent",
            "close_agent",
        ];
        let dispatch = ["spawn_agent", "list_agent_profiles"];
        let always = "read_agent_session";
        let never = "evaluate_agent";
        let ids = controls
            .into_iter()
            .chain(dispatch)
            .chain([always, never])
            .collect::<Vec<_>>();
        let initial = Probe::queue(&mut provider, &ids).run(&thread).await?;
        for id in dispatch.into_iter().chain([always]) {
            anyhow::ensure!(
                initial.found(id),
                "missing initial agent tool {id}: {initial:?}"
            );
        }
        for id in controls.into_iter().chain([never]) {
            anyhow::ensure!(
                !initial.found(id),
                "unexpected initial agent tool {id}: {initial:?}"
            );
        }

        let revision = thread.snapshot().runtime_bundle.revision;
        let (identity, resources, first) =
            spawn_child(&fixture, &owner, &caller, &host, false).await?;
        native_inbox_report(&fixture.runtime, &caller, &identity, &resources, &first).await?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while owner
                .0
                .state()
                .session
                .child_wake_leases
                .tracks(identity.thread_id.as_str())
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .context("child wake lease did not release after ACP report delivery")?;
        let with_child =
            wait_for_agent_catalog(&thread, &mut provider, &ids, revision, |catalog| {
                controls.iter().all(|id| catalog.found(id))
            })
            .await
            .context("member controls did not appear after child creation")?;
        anyhow::ensure!(dispatch.iter().all(|id| with_child.found(id)));

        let revision = thread.snapshot().runtime_bundle.revision;
        let current = runtime.config_runtime.read()?;
        runtime.config_runtime.update(current.revision, |config| {
            let mut config = config.clone();
            config.disabled_system_agents =
                crate::config::system_profile_ids(crate::config::test_builtin_agents().as_ref())?;
            Ok(config)
        })?;
        let profiles = runtime.config_runtime.agent_profiles_snapshot()?;
        let profile = profiles
            .catalog
            .profiles
            .iter()
            .find(|profile| profile.definition.definition_id == "acp-child")
            .context("test child Profile")?;
        runtime.settings().save_user_agent_profile(
            "disable-child-dispatch".into(),
            Some(&profile.definition.revision),
            "acp-child",
            &crate::config::UserAgentProfile {
                enabled: false,
                display_name: profile.definition.display_name.clone(),
                description: profile.definition.description.clone(),
                when_to_use: profile.definition.when_to_use.clone(),
                binding: profile.binding.clone(),
                workspace_mode: profile.workspace_mode,
            },
        )?;
        let after_revoke =
            wait_for_agent_catalog(&thread, &mut provider, &ids, revision, |catalog| {
                dispatch.iter().all(|id| !catalog.found(id))
            })
            .await
            .context("dispatch tools were not revoked after disabling the profiles")?;
        for id in controls.into_iter().chain([always]) {
            anyhow::ensure!(
                after_revoke.found(id),
                "lost agent tool {id}: {after_revoke:?}"
            );
        }
        anyhow::ensure!(!after_revoke.found(never));
        Ok(())
    };
    let result = std::panic::AssertUnwindSafe(scenario).catch_unwind().await;
    let closed = close_fixture(&fixture, result).await;
    let requests = provider.finish().await;
    closed?;
    requests?;
    Ok(())
}

async fn wait_for_agent_catalog(
    thread: &any_agent::thread::AgentHost,
    provider: &mut pl_provider_fixture::FixtureServer,
    ids: &[&str],
    mut revision: u64,
    matches: impl Fn(&discovery_fixture::Discovery) -> bool,
) -> Result<discovery_fixture::Discovery> {
    let mut snapshots = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(snapshot) = snapshots.next().await {
            if snapshot.runtime_bundle.revision <= revision {
                continue;
            }
            revision = snapshot.runtime_bundle.revision;
            let catalog = discovery_fixture::Probe::queue(provider, ids)
                .run(thread)
                .await?;
            if matches(&catalog) {
                return Ok(catalog);
            }
        }
        anyhow::bail!("Thread closed before the catalog matched")
    })
    .await?
}

#[tokio::test]
async fn native_and_acp_roots_control_and_observe_new_acp_children() -> Result<()> {
    for native in [true, false] {
        with_mixed_root(native, |fixture, owner, caller, host| {
            Box::pin(async move {
                let frozen_delegation = host.delegation();
                change_delegation_defaults(fixture)?;
                let (identity, resources, first) =
                    spawn_child(fixture, &owner, &caller, &host, true).await?;
                let agent = identity.agent_id.clone();
                session_unchanged(fixture, &caller, "during-new-child", frozen_delegation)?;
                let (first_ref, first_cursor) = if native {
                    (
                        native_inbox_report(
                            &fixture.runtime,
                            &caller,
                            &identity,
                            &resources,
                            &first,
                        )
                        .await?,
                        None,
                    )
                } else {
                    let (cursor, event, report) = acp_parent_report(&owner, &caller, None).await?;
                    assert_eq!(report["generation"], resources.generation);
                    assert_eq!(report["completionSequence"], first.completion_sequence);
                    assert_eq!(report["summary"], first.summary);
                    (
                        event["messageId"]
                            .as_str()
                            .context("ACP report reference")?
                            .to_owned(),
                        Some(cursor),
                    )
                };
                let read_report = |reference: &str| {
                    let input = serde_json::json!({"target":agent,"reportRef":reference});
                    let host = &host;
                    let caller = &caller;
                    async move {
                        let result = host
                            .read_agent_session(
                                call(host, caller, "read-exact-report"),
                                serde_json::from_value(input)?,
                            )
                            .await?;
                        Ok::<_, anyhow::Error>(serde_json::to_value(result)?)
                    }
                };
                let first_detail = read_report(&first_ref).await?;
                assert_eq!(first_detail["reportRef"], first_ref);
                assert_eq!(first_detail["status"], "available");
                assert_eq!(first_detail["content"], first.summary);
                let rows = host
                    .list(call(&host, &caller, "list"))
                    .await
                    .context("list after first ACP completion and Native inbox handoff")?;
                let row = rows
                    .iter()
                    .find(|row| row["id"] == agent.as_str())
                    .context("child row")?;
                assert_eq!(row["lastCompleted"]["summary"], "actual answer");
                assert_eq!(row["parentId"], caller.agent_id.as_str());
                assert!(row.get("frozenModel").is_none());
                wait_for_acknowledged_report(&resources, first.completion_sequence).await?;
                let send = host
                    .send(
                        call(&host, &caller, "send"),
                        AgentMessage {
                            id: "second".into(),
                            target: agent.to_string(),
                            message: "second task".into(),
                        },
                    )
                    .await?;
                assert!(send.sequence.is_none());
                let second = completion(&resources, first.completion_sequence).await?;
                let second_ref = if native {
                    native_inbox_report(&fixture.runtime, &caller, &identity, &resources, &second)
                        .await?
                } else {
                    let (_, event, report) =
                        acp_parent_report(&owner, &caller, first_cursor).await?;
                    assert_eq!(report["runRef"], send.run_ref);
                    event["messageId"]
                        .as_str()
                        .context("ACP second report reference")?
                        .to_owned()
                };
                let second_detail = read_report(&second_ref).await?;
                assert_eq!(second_detail["reportRef"], second_ref);
                assert_eq!(second_detail["content"], second.summary);
                let previous = read_report(&first_ref).await?;
                assert_eq!(previous["status"], "unavailable");
                assert_eq!(
                    previous["reportRef"], first_ref,
                    "must not substitute the latest report"
                );
                assert_eq!(previous["content"], "");
                assert!(
                    host.interrupt(call(&host, &caller, "stop-idle"), agent.as_str())
                        .await
                        .is_err()
                );
                let child_profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
                let child_host = owner.acp_agent_host(
                    &identity,
                    &resources,
                    &child_profiles,
                    host.delegation(),
                )?;
                assert!(child_host.spawn_profiles().is_empty());
                assert!(
                    child_host
                        .list_agent_profiles(call(&child_host, &identity, "query"))
                        .await
                        .is_err()
                );
                Ok(())
            })
        })
        .await?;
    }
    Ok(())
}

fn change_delegation_defaults(fixture: &Fixture) -> Result<()> {
    let current = fixture.runtime.config_runtime.read()?;
    fixture
        .runtime
        .config_runtime
        .update(current.revision, |config| {
            let mut config = config.clone();
            config.delegation.mode = crate::DelegationMode::Automatic;
            config.delegation.preference = crate::DelegationPreference::Economy;
            Ok(config)
        })?;
    Ok(())
}

#[tokio::test]
async fn native_and_acp_roots_restore_cold_children_with_new_report_generation() -> Result<()> {
    for native in [true, false] {
        with_mixed_root(native, |fixture, owner, caller, host| Box::pin(async move {
            let (identity, resources, first) = spawn_child(fixture, &owner, &caller, &host, false).await?;
            let agent = identity.agent_id.clone();
            let frozen_delegation = host.delegation();
            change_delegation_defaults(fixture)?;
            let old_cursor = if !native {
                let (cursor, _, first_report) = acp_parent_report(&owner, &caller, None).await?;
                assert_eq!(first_report["generation"], resources.generation);
                Some(cursor)
            } else {
                None
            };
            let first_message_id = if native {
                Some(native_inbox_report(&fixture.runtime, &caller, &identity, &resources, &first).await?)
            } else {
                None
            };
            let child_profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
            let child_host = owner.acp_agent_host(&identity, &resources, &child_profiles, host.delegation())?;
            let old_instance = resources.instance;
            let old_generation = resources.generation.clone();
            let mut inspection = fixture
                .runtime
                .acp().open_session(OpenAcpSessionRequest {
                    account_id: "business-peer".into(),
                    expected_connection_revision: fixture.revision,
                    workspace_id: fixture.workspace.id.clone(),
                    thread_id: Some(identity.thread_id.to_string()),
                    intent: AcpOpenIntent::Load {
                        session_id: "remote-one".into(),
                    },
                })
                .await?;
            assert!(
                inspection.observation.is_some(),
                "UI must receive the retained original observer"
            );
            Fixture::ready(&mut inspection).await?;
            let closed = fixture.runtime.acp().close_session(inspection.target).await?;
            assert!(closed.local_complete, "{closed:?}");
            assert_root_resident(&owner, &caller, native);
            drop(resources);
            let rows = host.list(call(&host, &caller, "cold-list")).await?;
            let row = rows
                .iter()
                .find(|row| row["id"] == agent.as_str())
                .context("cold child")?;
            assert_eq!(row["lifecycle"]["kind"], "cold");
            hold_peer_open(fixture)?;
            let sending = host.send(
                call(&host, &caller, "cold-send"),
                AgentMessage {
                    id: "cold".into(),
                    target: agent.to_string(),
                    message: "restored task".into(),
                },
            );
            tokio::pin!(sending);
            tokio::select! {
                result = &mut sending => anyhow::bail!("cold send settled before peer open gate: {result:?}"),
                result = peer_opening(fixture) => result?,
            }
            rename_during_open(fixture, &caller, "during-restored-child").await?;
            let send = sending.await?;
            session_unchanged(
                fixture,
                &caller,
                "during-restored-child",
                frozen_delegation,
            )?;
            assert!(send.sequence.is_none());
            let restored = owner
                .resident_acp(identity.thread_id.as_str())?
                .context("restored ACP resources")?;
            assert_ne!(restored.instance, old_instance);
            assert_ne!(restored.generation, old_generation);
            let cold_completed = completion(&restored, 0).await?;
            assert_eq!(
                cold_completed.completion_sequence,
                first.completion_sequence
            );
            if let Some(first_message_id) = first_message_id {
                let message_id = native_inbox_report(&fixture.runtime, &caller, &identity, &restored, &cold_completed).await?;
                assert_ne!(message_id, first_message_id);
            } else {
                let (new_cursor, _, report) =
                    acp_parent_report(&owner, &caller, old_cursor.clone()).await?;
                assert_eq!(report["generation"], restored.generation);
                assert_eq!(
                    report["completionSequence"],
                    cold_completed.completion_sequence
                );
                assert_eq!(report["summary"], cold_completed.summary);
                assert_ne!(Some(new_cursor.as_str()), old_cursor.as_deref());
            }
            assert!(
                child_host
                    .list(call(&child_host, &identity, "stale-host"))
                    .await
                    .is_err()
            );
            drop(restored);
            let result = host
                .close(
                    call(&host, &caller, "close"),
                    agent.as_str(),
                    pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
                )
                .await?;
            assert!(result.error.is_none(), "{result:?}");
            assert!(result.agents[0].execution_closed);
            assert!(result.agents[0].worktree_cleanup.is_terminal());
            assert!(owner.resident_acp(identity.thread_id.as_str())?.is_none());
            assert_root_resident(&owner, &caller, native);
            Ok(())
        })).await?;
    }
    Ok(())
}

#[tokio::test]
async fn rebuilt_native_runtime_restores_acp_child_and_delivers_a_new_inbox_report() -> Result<()> {
    with_mixed_root(true, |fixture, owner, caller, host| {
        Box::pin(async move {
            let (identity, resources, first) =
                spawn_child(fixture, &owner, &caller, &host, false).await?;
            let message_id =
                native_inbox_report(&fixture.runtime, &caller, &identity, &resources, &first)
                    .await?;
            let generation = resources.generation.clone();
            drop(resources);
            rebuild_native_parent_and_restore_child(
                fixture, &caller, &identity, generation, message_id,
            )
            .await?;
            assert!(
                host.list(call(&host, &caller, "old-runtime-host"))
                    .await
                    .is_err()
            );
            Ok(())
        })
    })
    .await
}

#[tokio::test]
async fn acp_target_forbidden_arguments_fail_before_membership_or_process_preparation() -> Result<()>
{
    let fixture = Fixture::new("replay").await?;
    let result = std::panic::AssertUnwindSafe(async {
save_profile(&fixture)?;
let (owner, caller, host) = host(&fixture, false).await?;
for field in [
    serde_json::json!({"modelSelection":{"accountId":"ignored","modelId":"ignored"}}),
    serde_json::json!({"writablePaths":[]}),
    serde_json::json!({"reviewTargetAgentId":"ignored"}),
    serde_json::json!({"reviewFeedback":"toExecutor"}),
] {
    let mut request = serde_json::json!({"profileId":"acp-child","taskSummary":"No side effect","message":"task"});
    request
        .as_object_mut()
        .unwrap()
        .extend(field.as_object().unwrap().clone());
    assert!(
        host.spawn(
            call(&host, &caller, "invalid"),
            serde_json::from_value(request)?
        )
        .await
        .is_err()
    );
}
assert_eq!(host.list(call(&host, &caller, "list")).await
    .context("list ACP root after forbidden spawn requests")?.len(), 1);
assert!(owner.observed_thread(caller.thread_id.as_str()).is_none());
let calls = std::fs::read_to_string(fixture.home.path().join("calls"))?;
assert_eq!(
    calls.lines().filter(|line| *line == "initialize").count(),
    1
);
Ok(())
}).catch_unwind().await;
    close_fixture(&fixture, result).await
}

#[tokio::test]
async fn cancelled_acp_parent_cannot_evaluate_open_terminal_native_child() -> Result<()> {
    use pl_model::config::{AccountConfig, AccountId};
    use pl_model::model::ModelDefinition;
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step};

    let fixture = Fixture::new("replay").await?;
    let mut provider = None;
    let result = std::panic::AssertUnwindSafe(async {
    provider = Some(FixtureServer::start(vec![Step::prompt(
        Protocol::Chat, "native-failure-task", 0,
        Reply::HttpError {
            status: 400, code: "mixed_native_fixture_failure".into(),
            message: "deliberate isolated Native failure".into(),
        },
        )]).await?);
    let provider = provider.as_ref().unwrap();
    let account_id = AccountId::new("mixed-native-fixture")?;
    let current = fixture.runtime.config_runtime.read()?;
    fixture.runtime.config_runtime.update(current.revision, |config| {
        let mut config = config.clone();
        config.models.accounts.insert(account_id.clone(), AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint("Mixed Native fixture", provider.base_url()),
            vec![ModelDefinition::compatible("mixed-native-model")],
        ));
        Ok(config)
    })?;
    fixture.runtime.settings().save_user_agent_profile(
        "save-native-child".into(), None,
        "native-child", &crate::config::UserAgentProfile {
            enabled: true, display_name: "Native child".into(),
            description: "Ordinary native task".into(), when_to_use: "Native report fixture".into(),
            workspace_mode: crate::AgentWorkspaceMode::Directory,
            binding: crate::AgentBinding::Native(crate::NativeAgentConfig {
                route: Some(crate::NewThreadModelRoute {
                    account_id: account_id.to_string(), model_id: "mixed-native-model".into(), effort: None,
                }),
                system_instructions: Some("Execute the ordinary task.".into()),
            }),
        },
    )?;
    change_delegation_defaults(&fixture)?;
    let (owner, caller, host) = host(&fixture, false).await?;
    let parent_resources = owner.resident_acp(caller.thread_id.as_str())?.context("ACP parent resources")?;

    let result = host.spawn(call(&host, &caller, "spawn-native"), serde_json::from_value::<AgentSpawn>(
        serde_json::json!({"profileId":"native-child","taskSummary":"Native failure evidence","message":"native-failure-task","modelSelection":{"accountId":account_id,"modelId":"mixed-native-model"}})
    )?).await.context("ACP root spawn ordinary Native child")?;
    assert!(result.receipt.message_accepted, "{:?}", result.message_error);
    assert!(result.receipt.model.is_some());
    assert!(result.receipt.message_sequence.is_some());
    let agent = crate::AgentId::new(result.receipt.agent_id)?;
    let identity = fixture.runtime.workspaces.directory_state
        .member_identity(&caller.session_id, &agent).context("Native child identity")?;
    assert_eq!(identity.parent_agent_id.as_ref(), Some(&caller.agent_id));
    let (report_cursor, event, body) = acp_parent_report(&owner, &caller, None)
        .await
        .context("ACP root anywork_wait reads Native child's source report")?;
    assert_eq!(body["childId"], identity.thread_id.as_str());
    let accepted = result.receipt.run_ref.as_deref().context("accepted run reference")?;
    assert_eq!(body["runRefs"], serde_json::json!([accepted]));
    let report_ref = event["messageId"].as_str().context("native report reference")?;
    use any_agent::thread::observe::{JoinCondition, ObservationReason, ObserveRequest, ObserveTarget};
    let core = parent_resources.program_owner.get().context("ACP parent's Core owner")?;
    let observed = core.observe_join(
        ObserveRequest::new(JoinCondition::All)
            .with_targets(vec![ObserveTarget::WakeKey(accepted.to_owned())])
            .with_cursor(Some(report_cursor)),
        tokio_util::sync::CancellationToken::new(),
    ).await?;
    assert_eq!(observed.reason, ObservationReason::Actionable);
    assert!(observed.batch.events.is_empty(), "ACK must not re-inject the report");
    assert_eq!(observed.settled[0].reference.as_deref(), Some(report_ref));
    assert_eq!(observed.settled[0].status, any_agent::thread::task::TaskStatus::Failed);
    let exact = host.read_agent_session(
        call(&host, &caller, "read-native-failure-report"),
        serde_json::from_value(serde_json::json!({"target": agent, "reportRef": report_ref}))?,
    ).await?;
    let detail = serde_json::to_value(exact)?;
    assert_eq!(detail["reportRef"], report_ref);
    assert_eq!(detail["status"], "available");
    assert!(detail["summary"].as_str().is_some_and(|summary| summary.contains("status=failed")));
    assert_eq!(body["turn"]["state"]["kind"], "failed");
    assert!(body["review"].is_null(), "ordinary child must not create structured review");
    let turn_id = body["turnId"].as_str().context("original terminal turn identity")?;
    let reader = fixture
        .runtime
        .sessions()
        .open_history_reader(
            identity.thread_id.as_str(),
            crate::history::HISTORY_PROTOCOL_VERSION,
        )
        .await?;
    let terminal_sequence = body["commitSequence"]
        .as_u64()
        .context("durable terminal sequence")?;
    assert_eq!(body["commitSequence"], terminal_sequence);
    let epoch: any_agent::thread::current::RuntimeEpoch = body["runtimeEpoch"]
        .as_str()
        .context("frozen terminal runtime epoch")?
        .parse()?;
    assert_eq!(
        event["messageId"],
        pl_studio_session::native_report::terminal_report_id(
            identity.thread_id.as_str(),
            epoch,
            terminal_sequence.try_into()?,
        )
    );
    assert_eq!(event["sourceId"], format!("studio.child:{}", identity.thread_id));
    let child = owner.observed_thread(identity.thread_id.as_str()).context("Native child owner")?;
    assert!(child.snapshot().execution.is_none());
    let failed_turn_durable = || {
        let reader = &reader;
        async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                let turn_page = reader
                    .events_page(
                        crate::history::HistoryEventsQuery::Turn {
                            turn_id: turn_id.to_owned(),
                        },
                        None,
                        None,
                        crate::history::HistoryDemand {
                            max_rows: 16,
                            max_bytes: 1024 * 1024,
                        },
                    )
                    .await?;
                if turn_page.entries.iter().any(|entry| {
                    entry.row_scope == Some(crate::history::HistoryBusinessRowScope::Turn)
                        && matches!(
                            pl_studio_storage::history::event::decode_business_head_from_record(entry),
                            Ok(crate::history::HistoryBusinessRowHead::Turn(
                                crate::history::HistoryTurnHead {
                                    state: crate::history::HistoryTurnState::Failed,
                                    ..
                                }
                            ))
                        )
                }) {
                    return Ok::<bool, anyhow::Error>(true);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(false);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    assert!(
        failed_turn_durable().await?,
        "the child's original failed Turn remains durable"
    );

    let evaluation_input = crate::AgentEvaluationInput {
        expected_turn_id: turn_id.to_owned(),
        expected_revision: 0,
        task_category: crate::AgentTaskCategory::Coding,
        outcome: crate::AgentEvaluationOutcome::Failed,
        quality: Some(2),
        instruction_following: Some(4),
        comment: "The failed result preserved the original failure evidence.".into(),
    };
    let request = |evaluation: &crate::AgentEvaluationInput| crate::EvaluateAgentRequest {
        target: identity.thread_id.to_string(),
        evaluation: evaluation.clone(),
    };
    let first_evaluation = owner
        .evaluate_agent(caller.thread_id.to_string(), request(&evaluation_input))
        .await
        .context("ACP root writes the first direct Native evaluation")?;
    assert_eq!(first_evaluation.write, crate::AgentEvaluationWrite::Created);
    assert_eq!(first_evaluation.evaluation.revision, 1);
    let replayed = owner
        .evaluate_agent(caller.thread_id.to_string(), request(&evaluation_input))
        .await?;
    assert_eq!(replayed.write, crate::AgentEvaluationWrite::Unchanged);
    assert_eq!(replayed.evaluation.revision, 1);
    assert_eq!(child.snapshot().lifecycle, any_agent::thread::ThreadLifecycle::Open);
    parent_resources.cancel();
    let error = owner
        .evaluate_agent(caller.thread_id.to_string(), request(&evaluation_input))
        .await
        .expect_err("cancelled ACP parent must not evaluate an open Native child");
    assert!(format!("{error:#}").to_lowercase().contains("closed"), "unexpected admission error: {error:#}");
    Ok(())
}).catch_unwind().await;
    let provider_cleanup = match provider {
        Some(provider) => provider.shutdown().await.and_then(|report| report.verify()),
        None => Ok(()),
    };
    let result = close_fixture(&fixture, result).await;
    provider_cleanup?;
    result
}

#[tokio::test]
async fn acp_root_reads_native_failed_report_from_child_history_and_closes_without_parent_ack()
-> Result<()> {
    use pl_model::config::{AccountConfig, AccountId};
    use pl_model::model::ModelDefinition;
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step};

    let fixture = Fixture::new("replay").await?;
    let mut provider = None;
    let result = std::panic::AssertUnwindSafe(async {
    provider = Some(FixtureServer::start(vec![Step::prompt(
        Protocol::Chat, "native-failure-task", 0,
        Reply::HttpError {
            status: 400, code: "mixed_native_fixture_failure".into(),
            message: "deliberate isolated Native failure".into(),
        },
    ), Step::prompt(
        Protocol::Chat, "native-evaluation-followup", 1,
        Reply::Sse(vec![
            serde_json::json!({"id":"followup-response","model":"mixed-native-model","choices":[{"index":0,"delta":{"role":"assistant","content":"Follow-up completed."},"finish_reason":null}]}),
            serde_json::json!({"id":"followup-response","model":"mixed-native-model","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}}),
        ]),
    )]).await?);
    let provider = provider.as_ref().unwrap();
    let account_id = AccountId::new("mixed-native-fixture")?;
    let current = fixture.runtime.config_runtime.read()?;
    fixture.runtime.config_runtime.update(current.revision, |config| {
        let mut config = config.clone();
        config.models.accounts.insert(account_id.clone(), AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint("Mixed Native fixture", provider.base_url()),
            vec![ModelDefinition::compatible("mixed-native-model")],
        ));
        Ok(config)
    })?;
    fixture.runtime.settings().save_user_agent_profile(
        "save-native-child".into(), None,
        "native-child", &crate::config::UserAgentProfile {
            enabled: true, display_name: "Native child".into(),
            description: "Ordinary native task".into(), when_to_use: "Native report fixture".into(),
            workspace_mode: crate::AgentWorkspaceMode::Directory,
            binding: crate::AgentBinding::Native(crate::NativeAgentConfig {
                route: Some(crate::NewThreadModelRoute {
                    account_id: account_id.to_string(), model_id: "mixed-native-model".into(), effort: None,
                }),
                system_instructions: Some("Execute the ordinary task.".into()),
            }),
        },
    )?;
    change_delegation_defaults(&fixture)?;
    let (owner, caller, host) = host(&fixture, false).await?;
    let parent_resources = owner.resident_acp(caller.thread_id.as_str())?.context("ACP parent resources")?;
    let parent_instance = parent_resources.instance;
    let result = host.spawn(call(&host, &caller, "spawn-native"), serde_json::from_value::<AgentSpawn>(
        serde_json::json!({"profileId":"native-child","taskSummary":"Native failure evidence","message":"native-failure-task","modelSelection":{"accountId":account_id,"modelId":"mixed-native-model"}})
    )?).await.context("ACP root spawn ordinary Native child")?;
    assert!(result.receipt.message_accepted, "{:?}", result.message_error);
    assert!(result.receipt.model.is_some());
    assert!(result.receipt.message_sequence.is_some());
    let agent = crate::AgentId::new(result.receipt.agent_id)?;
    let identity = fixture.runtime.workspaces.directory_state
        .member_identity(&caller.session_id, &agent).context("Native child identity")?;
    assert_eq!(identity.parent_agent_id.as_ref(), Some(&caller.agent_id));
    let (report_cursor, event, body) = acp_parent_report(&owner, &caller, None)
        .await
        .context("ACP root anywork_wait reads Native child's source report")?;
    assert_eq!(body["childId"], identity.thread_id.as_str());
    assert_eq!(body["turn"]["state"]["kind"], "failed");
    assert!(body["review"].is_null(), "ordinary child must not create structured review");
    let turn_id = body["turnId"].as_str().context("original terminal turn identity")?;
    let reader = fixture
        .runtime
        .sessions()
        .open_history_reader(
            identity.thread_id.as_str(),
            crate::history::HISTORY_PROTOCOL_VERSION,
        )
        .await?;
    let terminal_sequence = body["commitSequence"]
        .as_u64()
        .context("durable terminal sequence")?;
    assert_eq!(body["commitSequence"], terminal_sequence);
    let epoch: any_agent::thread::current::RuntimeEpoch = body["runtimeEpoch"]
        .as_str()
        .context("frozen terminal runtime epoch")?
        .parse()?;
    assert_eq!(
        event["messageId"],
        pl_studio_session::native_report::terminal_report_id(
            identity.thread_id.as_str(),
            epoch,
            terminal_sequence.try_into()?,
        )
    );
    assert_eq!(event["sourceId"], format!("studio.child:{}", identity.thread_id));
    let child = owner.observed_thread(identity.thread_id.as_str()).context("Native child owner")?;
    assert!(child.snapshot().execution.is_none());
    let failed_turn_durable = || {
        let reader = &reader;
        async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                let turn_page = reader
                    .events_page(
                        crate::history::HistoryEventsQuery::Turn {
                            turn_id: turn_id.to_owned(),
                        },
                        None,
                        None,
                        crate::history::HistoryDemand {
                            max_rows: 16,
                            max_bytes: 1024 * 1024,
                        },
                    )
                    .await?;
                if turn_page.entries.iter().any(|entry| {
                    entry.row_scope == Some(crate::history::HistoryBusinessRowScope::Turn)
                        && matches!(
                            pl_studio_storage::history::event::decode_business_head_from_record(entry),
                            Ok(crate::history::HistoryBusinessRowHead::Turn(
                                crate::history::HistoryTurnHead {
                                    state: crate::history::HistoryTurnState::Failed,
                                    ..
                                }
                            ))
                        )
                }) {
                    return Ok::<bool, anyhow::Error>(true);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(false);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    assert!(
        failed_turn_durable().await?,
        "the child's original failed Turn remains durable"
    );

    let mut evaluation_input = crate::AgentEvaluationInput {
        expected_turn_id: turn_id.to_owned(),
        expected_revision: 0,
        task_category: crate::AgentTaskCategory::Coding,
        outcome: crate::AgentEvaluationOutcome::Failed,
        quality: Some(2),
        instruction_following: Some(4),
        comment: "The failed result preserved the original failure evidence.".into(),
    };
    let request = |evaluation: &crate::AgentEvaluationInput| crate::EvaluateAgentRequest {
        target: identity.thread_id.to_string(),
        evaluation: evaluation.clone(),
    };
    let first_evaluation = owner
        .evaluate_agent(caller.thread_id.to_string(), request(&evaluation_input))
        .await
        .context("ACP root writes the first direct Native evaluation")?;
    assert_eq!(first_evaluation.write, crate::AgentEvaluationWrite::Created);
    assert_eq!(first_evaluation.evaluation.revision, 1);
    let replayed = owner
        .evaluate_agent(caller.thread_id.to_string(), request(&evaluation_input))
        .await?;
    assert_eq!(replayed.write, crate::AgentEvaluationWrite::Unchanged);
    assert_eq!(replayed.evaluation.revision, 1);
    host.send(
        call(&host, &caller, "native-evaluation-followup"),
        AgentMessage {
            id: "native-evaluation-followup".into(),
            target: agent.to_string(),
            message: "native-evaluation-followup".into(),
        },
    )
    .await
    .context("ACP root sends follow-up work to the Native child")?;
    let (_, _, followup_report) = acp_parent_report(
        &owner,
        &caller,
        Some(report_cursor),
    )
    .await
    .context("ACP root receives the new Native terminal report")?;
    let followup_turn = followup_report["turnId"]
        .as_str()
        .context("follow-up terminal turn id")?;
    anyhow::ensure!(followup_turn != turn_id, "follow-up must produce a new final Turn");
    evaluation_input.expected_turn_id = followup_turn.to_owned();
    evaluation_input.expected_revision = 1;
    evaluation_input.comment = "The terminal failure was reviewed after follow-up.".into();
    let updated = owner
        .evaluate_agent(caller.thread_id.to_string(), request(&evaluation_input))
        .await?;
    assert_eq!(updated.write, crate::AgentEvaluationWrite::Updated);
    assert_eq!(updated.evaluation.revision, 2);
    assert_eq!(updated.evaluation.parent_agent_id, caller.thread_id.to_string());
    assert_eq!(updated.evaluation.profile_id, "native-child");
    let details = host
        .get_delegation_models(
            call(&host, &caller, "evaluation-model-details"),
            crate::GetDelegationModelsRequest {
                models: vec![crate::GetDelegationModelRequest {
                    account_id: updated.evaluation.model.account_id.to_string(),
                    model_id: updated.evaluation.model.model_id.clone(),
                }],
                evaluation_page: None,
            },
        )
        .await?;
    let [crate::DelegationModelResult::Found { detail, .. }] = details.results.as_slice() else {
        anyhow::bail!("expected frozen Native model details: {:?}", details.results);
    };
    let [projected] = detail.recent_evaluations.as_slice() else {
        anyhow::bail!("expected one projected evaluation: {:?}", detail.recent_evaluations);
    };
    assert_eq!(projected, &updated.evaluation);
    assert_eq!(projected.parent_agent_id, caller.thread_id.to_string());
    assert_eq!(projected.profile_id, "native-child");
    let child_snapshot = child.snapshot();
    let (frozen_profile, _) = crate::studio::model_route::saved_profile(&child_snapshot)?
        .context("frozen child Profile")?;
    let frozen_delegation = crate::studio::delegation::saved(&child_snapshot)?
        .context("frozen child delegation")?;
    assert_eq!(projected.profile_id, frozen_profile.profile_id);
    assert_eq!(projected.model, crate::studio::delegation::profile_model(&frozen_profile));
    assert_eq!(projected.mode, frozen_delegation.mode);
    assert_eq!(projected.preference, frozen_delegation.preference);

    let protocol = fixture.runtime.workspaces.directory_state
        .thread_snapshot(identity.thread_id.as_str())?.context("Native child projection")?;
    assert_eq!(
        owner.acknowledge_parent_reports(&protocol).await?,
        crate::session::observation::ParentReportAcknowledgement::Absent,
    );
    assert!(owner.observed_thread(caller.thread_id.as_str()).is_none());
    assert_eq!(owner.resident_acp(caller.thread_id.as_str())?.unwrap().instance, parent_instance);
    assert_eq!(provider.live_status().accepted, 2);
    assert_eq!(provider.live_status().rejected, 0);
    evaluation_input.expected_revision = 2;
    let closed = host.close(
        call(&host, &caller, "close-native-with-evaluation"),
        agent.as_str(),
        pl_tool::collaboration::thread::AgentCloseOptions {
            force: false,
            evaluation: pl_tool::collaboration::thread::CloseEvaluation::Record(
                evaluation_input.clone(),
            ),
        },
    ).await?;
    assert!(closed.error.is_none(), "{closed:?}");
    let close_evaluation = closed
        .evaluation
        .as_ref()
        .context("close_agent must return the committed evaluation receipt")?;
    assert_eq!(close_evaluation.write, crate::AgentEvaluationWrite::Unchanged);
    assert_eq!(close_evaluation.evaluation.revision, 2);
    assert!(closed.agents[0].execution_closed);
    assert!(closed.agents[0].worktree_cleanup.is_terminal());
    let record = fixture.runtime.store.read_thread(identity.thread_id.as_str()).await?.context("Native child record")?;
    let current = crate::studio::thread_factory::recovery::load_current_for_recovery(
        &fixture.runtime.store, &record.into(),
    ).await?.context("Native child's own final saved current")?;
    assert_eq!(current.state.lifecycle, any_agent::thread::ThreadLifecycle::Closed);
    let close_record = fixture.runtime.store.agent_close(identity.thread_id.as_str()).await?.context("durable permanent close")?;
    assert!(close_record.execution_closed && close_record.worktree_cleanup.is_terminal());
    let persisted = host
        .get_delegation_models(
            call(&host, &caller, "read-closed-child-evaluation"),
            crate::GetDelegationModelsRequest {
                models: vec![crate::GetDelegationModelRequest {
                    account_id: updated.evaluation.model.account_id.to_string(),
                    model_id: updated.evaluation.model.model_id.clone(),
                }],
                evaluation_page: None,
            },
        )
        .await?;
    let [crate::DelegationModelResult::Found { detail, .. }] = persisted.results.as_slice() else {
        anyhow::bail!("closed evaluation remains queryable: {:?}", persisted.results);
    };
    assert_eq!(detail.recent_evaluations[0].revision, 2);
    // Model the recovered directory snapshot after Native dispatch is disabled:
    // the active root host's frozen Profile cannot be rewritten in place.
    let mut refreshed_root = host.clone();
    refreshed_root
        .catalog
        .profiles
        .retain(|profile| profile.definition.definition_id != "native-child");
    let registrations = crate::studio::runtime::acp_host_mcp::program_catalog(
        Arc::new(refreshed_root),
        None,
    )
    .await?;
    anyhow::ensure!(
        program_catalog_contains_evaluate(&registrations),
        "restored direct Native child keeps evaluate_agent visible after dispatch is disabled"
    );
    assert!(owner.observed_thread(caller.thread_id.as_str()).is_none());
    assert_eq!(owner.resident_acp(caller.thread_id.as_str())?.unwrap().instance, parent_instance);
    let refused = host.send(call(&host, &caller, "closed-native-send"), AgentMessage {
        id: "after-close".into(), target: agent.to_string(), message: "must not run".into(),
    }).await.expect_err("explicitly closed child must reject new input");
    let failure = anyhow::Error::new(refused);
    let conflict = failure.chain()
        .find_map(|cause| cause.downcast_ref::<crate::StudioError>())
        .with_context(|| format!("missing permanent-close diagnostic: {failure:#}"))?;
    assert_eq!(conflict.code, crate::StudioErrorCode::Conflict);
    assert!(!conflict.retryable);
    assert!(!conflict.correlation_id.is_empty());
    assert_eq!(conflict.message, "Permanently closed agent cannot execute or receive a new evaluation");
    parent_resources.cancel();
    anyhow::ensure!(
        owner
            .evaluate_agent(caller.thread_id.to_string(), request(&evaluation_input))
            .await
            .is_err(),
        "cancelled ACP root must not evaluate"
    );
    // The ACP root is not a Native session entry. Once its Native child is fully
    // closed, release the shared connection explicitly and prove the owner has no
    // descendant obligation left before fixture-wide runtime shutdown.
    owner.close(identity.thread_id.as_str()).await?;
    assert!(owner.observed_thread(identity.thread_id.as_str()).is_none());
    let parent_close = parent_resources.close().await;
    assert!(
        parent_close.local_complete(),
        "ACP root cleanup retained local resources: {parent_close:?}"
    );
    assert!(parent_close.driver_error.is_none(), "{parent_close:?}");
    assert!(owner.close_session().await.is_empty());
    Ok(())
}).catch_unwind().await;
    let provider_cleanup = match provider {
        Some(provider) => provider.shutdown().await.and_then(|report| report.verify()),
        None => Ok(()),
    };
    let result = close_fixture(&fixture, result).await;
    match result {
        Ok(()) => provider_cleanup,
        Err(error) => match provider_cleanup {
            Ok(()) => Err(error),
            Err(cleanup) => {
                Err(error.context(format!("provider shutdown also failed: {cleanup:#}")))
            }
        },
    }
}

#[tokio::test]
async fn native_parent_parks_on_acp_child_wake_lease_and_wakes_on_completion() -> Result<()> {
    use any_agent::{
        context::{ContextContent, OpaquePayload},
        thread::{ExecutionPhase, ModelStepLimit, TurnInput, TurnOutcome},
    };
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};

    let report_payload = serde_json::json!({
        "agentId": "acp-worker-1",
        "backend": "acp",
        "generation": "gen-1",
        "completionSequence": 1,
        "summary": "acp done",
    })
    .to_string();
    let report_id = "studio.acp.12:acp-worker-1:gen-1:1";
    let report_context = "[child_report] childId=acp-worker-1 backend=acp runInstance=7 runSequence=1 generation=gen-1 completionSequence=1 reportRef=studio.acp.12:acp-worker-1:gen-1:1 status=endTurn contentState=complete\n\nacp done";

    let fixture = Fixture::new("replay").await?;
    let provider = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "delegate",
            0,
            Reply::Sse(responses_text("parked", "wake-step-1", "standalone-model")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            report_context,
            1,
            Reply::Sse(responses_text(
                "all done",
                "wake-step-2",
                "standalone-model",
            )),
        ),
    ])
    .await?;

    let scenario = async {
        save_profile(&fixture)?;
        let config = discovery_fixture::configuration(&provider)?;
        let (owner, caller, _host) =
            Box::pin(host_with_model(&fixture, true, Some(config))).await?;
        let thread = owner
            .observed_thread(caller.thread_id.as_str())
            .context("Native root thread")?;

        // Acquire a wake lease on the Native parent for a pending child before the Turn starts.
        let lease = owner.acquire_child_wake_lease(caller.thread_id.as_str(), "acp-held-child");
        lease.bind_native_message(1);
        let running = {
            let thread = thread.clone();
            tokio::spawn(async move {
                thread
                    .run_turn(TurnInput {
                        turn_id: "wake-turn".into(),
                        attempt_prefix: "wake-attempt".into(),
                        content: vec![ContextContent::Text {
                            text: "delegate".into(),
                        }],
                        max_model_steps: ModelStepLimit::Unlimited,
                        cancellation: Default::default(),
                    })
                    .await
            })
        };

        let mut snapshots = thread.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snap = snapshots.next().await.context("thread closed")?;
                if snap
                    .execution
                    .as_ref()
                    .is_some_and(|exec| exec.phase == ExecutionPhase::Waiting)
                {
                    break Ok::<_, anyhow::Error>(());
                }
            }
        })
        .await??;

        // Simulate ACP child terminal delivery via acp.rs live path (`deliver_parent_report(..., true)`).
        let services = owner
            .0
            .state()
            .host
            .agent_services
            .clone()
            .context("agent services")?;
        let message = any_agent::thread::inbox::ThreadMessage {
            kind: any_agent::context::AgentMessageKind::Report,
            id: report_id.into(),
            source_id: "agent:acp-held-child".into(),
            payload: OpaquePayload::text(report_payload),
            context: vec![ContextContent::Text {
                text: report_context.into(),
            }],
        };
        services
            .deliver_parent_report(&owner, caller.thread_id.as_str(), message.clone(), true)
            .await?;
        // Settle only after the report and its wake were handed over.
        owner.settle_native_child_wake_leases(
            "acp-held-child",
            crate::session::wake_leases::NativeTerminalSettlement::new(1),
        );

        let completion = tokio::time::timeout(Duration::from_secs(5), running)
            .await??
            .context("turn completion")?;
        assert_eq!(completion.outcome, TurnOutcome::Completed);
        assert_eq!(completion.model_steps, 2);

        let accepted_through = thread.snapshot().inbox_sequence;
        services
            .deliver_parent_report(&owner, caller.thread_id.as_str(), message, true)
            .await?;
        assert_eq!(thread.snapshot().inbox_sequence, accepted_through);
        assert!(
            thread.snapshot().execution.is_none(),
            "duplicate report must not wake the parent"
        );

        // Also verify ParentWakeGate All + failure break + ActiveTurnOnly on idle thread.
        owner.arm_parent_wake_gate_all(
            caller.thread_id.as_str(),
            ["c1".to_owned(), "c2".to_owned()].into_iter().collect(),
        );
        assert!(!owner.should_wake_parent_for_child(caller.thread_id.as_str(), "c1", false));
        assert!(owner.should_wake_parent_for_child(caller.thread_id.as_str(), "c2", true));

        let delivery = owner
            .notify_parent(
                caller.thread_id.as_str(),
                any_agent::thread::inbox::ThreadMessage {
                    kind: any_agent::context::AgentMessageKind::Report,
                    id: "child-interaction-idle".into(),
                    source_id: "studio.child-interaction:child-x".into(),
                    payload: OpaquePayload::text("resolved"),
                    context: vec![ContextContent::Text {
                        text: "resolved".into(),
                    }],
                },
                crate::session::observation_delivery::ParentNotificationWake::ActiveTurnOnly,
            )
            .await?;
        assert!(matches!(
            delivery,
            crate::session::observation::ParentMessageDelivery::Accepted { .. }
        ));
        // Idle parent must stay idle without spawning an automatic step.
        assert!(thread.snapshot().execution.is_none());
        Ok(())
    };
    let result = std::panic::AssertUnwindSafe(scenario).catch_unwind().await;
    let closed = close_fixture(&fixture, result).await;
    let requests = provider.finish().await;
    closed?;
    let requests = requests?;
    assert_eq!(
        requests.len(),
        2,
        "one request to park, one request to resume"
    );
    assert!(!requests[0].body.to_string().contains(report_id));
    let observed_request = requests
        .last()
        .context("parent model's post-report request")?;
    let observed_json = observed_request.body.to_string();
    anyhow::ensure!(
        observed_json.contains("runInstance=7 runSequence=1 generation=gen-1 completionSequence=1")
            && observed_json.matches(report_id).count() == 1
            && observed_json.contains("contentState=complete")
            && observed_json.contains("acp done"),
        "Native model request did not contain ACP report identity and terminal text: {observed_json}"
    );
    Ok(())
}

fn git(path: &std::path::Path, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().into())
}

fn init_close_test_repo(root: &std::path::Path) -> Result<()> {
    git(root, &["init", "-b", "main"])?;
    git(root, &["config", "user.name", "Close fixture"])?;
    git(root, &["config", "user.email", "close@example.invalid"])?;
    std::fs::write(root.join(".gitignore"), ".anywork/\n")?;
    git(root, &["add", ".gitignore"])?;
    git(root, &["commit", "-m", "base"])?;
    Ok(())
}

#[tokio::test]
async fn acp_worktree_close_admits_the_whole_tree_then_rechecks_before_git_removal() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let runtime = &fixture.runtime;
    let result = std::panic::AssertUnwindSafe(async {
        let root = std::path::Path::new(&fixture.workspace.path);
        init_close_test_repo(root)?;
        save_profile_for_workspace(&fixture, crate::AgentWorkspaceMode::Worktree)?;
        let (owner, caller, root_host) = Box::pin(host(&fixture, false)).await?;
        let (parent, parent_resources, _) =
            Box::pin(spawn_child(&fixture, &owner, &caller, &root_host, false)).await?;
        let parent_id = parent.thread_id.as_str();
        let parent_path = std::path::PathBuf::from(runtime.store.workspace_identity(parent_id).await?
            .context("parent worktree binding")?.root);

        // Modern spawn is root-only. Seed a previously published cold descendant
        // without relaxing production spawn policy; its checkout and lease are real.
        use crate::studio::worktree::worktree_lease::{
            WorkspaceEndpoint, WorkspaceIdentity, WorktreeLeaseState,
        };
        use pl_studio_storage::studio_store::directory::DirectoryDelta;
        let child_id = "saved-acp-grandchild";
        let mut child = runtime.store.directory_member(parent_id)?.context("ACP parent directory")?.agent;
        child.agent_id = child_id.into();
        child.thread_id = child_id.into();
        child.parent_agent_id = Some(parent.agent_id.to_string());
        runtime.workspaces.directory_state.commit_directory(DirectoryDelta {
            agent_upserts: vec![child],
            ..Default::default()
        }).await?;
        let mut lease = runtime.workspaces.worktrees.get(parent_id).context("parent lease")?;
        let child_path = crate::agent::worktree::WorktreeManager::allocate_path(
            &runtime.store.product().paths().worktrees_dir(),
            std::path::Path::new(&lease.repository_root),
            &lease.root_thread_id,
            &crate::agent::worktree::WorktreeOwnership::Child {
                child_id: child_id.into(),
            },
        );
        std::fs::create_dir_all(child_path.parent().context("child worktree slot")?)?;
        let child_path_str = child_path.to_str().context("fixture checkout path")?;
        git(root, &["worktree", "add", "--detach", child_path_str, &lease.base_commit])?;
        lease.owner_thread_id = child_id.into();
        lease.path = child_path_str.into();
        lease.revision = 1;
        lease.state = WorktreeLeaseState::Prepared;
        runtime.store.bind_workspace_identity(child_id, &WorkspaceIdentity::canonical(
            WorkspaceEndpoint::Local, lease.path.clone(),
        )?).await?;
        runtime.workspaces.worktrees.record_durable(lease).await?;
        std::fs::write(parent_path.join("delivery.txt"), "deliver parent commit\n")?;
        git(&parent_path, &["add", "delivery.txt"])?;
        git(&parent_path, &["commit", "-m", "delivery"])?;
        let delivery = git(&parent_path, &["rev-parse", "HEAD"])?;

        let close = |id| {
            root_host.close(
                call(&root_host, &caller, id), parent.agent_id.as_str(),
                pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
            )
        };
        let error = close("refuse-entire-subtree").await.expect_err("parent HEAD is not delivered");
        assert!(error.to_string().contains("child HEAD is not contained"), "{error:#}");
        assert!(runtime.store.agent_close(parent_id).await?.is_none());
        assert!(runtime.store.agent_close(child_id).await?.is_none());
        assert!(child_path.is_dir() && parent_path.is_dir());

        // The resident ACP member can still accept work after batch refusal.
        let parent_target = crate::AcpSessionTarget {
            session_id: caller.session_id.to_string(),
            agent_id: parent.agent_id.to_string(),
            thread_id: parent_id.into(),
            instance: parent_resources.instance,
        };
        let content = || vec![crate::acp_schema::ContentBlock::Text(
            crate::acp_schema::TextContent::new("continue work after close refusal"),
        )];
        git(root, &["merge", "--ff-only", &delivery])?;
        std::fs::write(fixture.home.path().join("mode"), "prompt-hold")?;
        runtime.acp().prompt_session(parent_target.clone(), content()).await?;
        let error = close("refuse-active-member").await.expect_err("ACP run is still active");
        assert!(error.to_string().contains("interrupt ACP child execution"), "{error:#}");
        assert!(runtime.store.agent_close(parent_id).await?.is_none());
        assert!(runtime.store.agent_close(child_id).await?.is_none());
        std::fs::write(fixture.home.path().join("release"), "release")?;
        assert!(completion(&parent_resources, 1).await?.result.is_ok());

        // Change real Git state after the exact removal grant was persisted. The
        // second validation must reject without invoking Git removal, and permit retry.
        let (entered, release) = runtime.session_commands.thread_factory.child_git_removal_pause.arm(child_id);
        let racing_close = close("block-at-removal-recheck");
        tokio::pin!(racing_close);
        tokio::select! {
            result = &mut racing_close => anyhow::bail!("close bypassed the removal boundary: {result:?}"),
            arrived = entered => arrived?,
        }
        let intent = runtime.store.agent_close(child_id).await?.context("durable close intent")?;
        assert!(intent.execution_closed && intent.git.context("exact remove grant")?.phase == pl_studio_storage::agent_close::RemovalPhase::CheckoutRequested);
        std::fs::write(child_path.join("late-edit.txt"), "not authorized for deletion\n")?;
        release.send(()).expect("resume removal recheck");
        let interrupted = racing_close.await?;
        assert!(interrupted.error.is_some_and(|error| error.message.contains("uncommitted")));
        assert!(child_path.join("late-edit.txt").is_file());
        let blocked = runtime.store.agent_close(child_id).await?.context("retained close record")?;
        assert!(blocked.git.context("retryable remove grant")?.phase == pl_studio_storage::agent_close::RemovalPhase::Preflight);
        assert!(runtime.acp().prompt_session(parent_target, content()).await.is_err());

        std::fs::remove_file(child_path.join("late-edit.txt"))?;
        let retried = close("retry-known-before-removal").await?;
        assert!(retried.error.is_none(), "{retried:?}");
        assert_eq!(retried.agents.len(), 2);
        assert!(retried.agents.iter().all(|agent| agent.execution_closed
            && matches!(agent.worktree_cleanup, pl_tool::collaboration::control::AgentWorktreeCleanup::Removed { .. })));
        assert!(!child_path.exists() && !parent_path.exists());
        Ok(())
    })
    .catch_unwind()
    .await;
    close_fixture(&fixture, result).await
}

#[tokio::test]
async fn acp_worktree_close_reports_missing_checkout_without_removing_registration() -> Result<()> {
    use pl_tool::collaboration::{control::AgentWorktreeCleanup, thread::AgentCloseOptions};
    use std::path::{Path, PathBuf};

    let fixture = Fixture::new("replay").await?;
    let runtime = &fixture.runtime;
    let result = std::panic::AssertUnwindSafe(async {
        let root = Path::new(&fixture.workspace.path);
        init_close_test_repo(root)?;
        save_profile_for_workspace(&fixture, crate::AgentWorkspaceMode::Worktree)?;
        let (owner, caller, root_host) = Box::pin(host(&fixture, false)).await?;
        let (child, _, _) =
            Box::pin(spawn_child(&fixture, &owner, &caller, &root_host, false)).await?;
        let identity = runtime
            .store
            .workspace_identity(child.thread_id.as_str())
            .await?
            .context("child worktree binding")?;
        let path = PathBuf::from(&identity.root);
        let registrations = || git(root, &["worktree", "list", "--porcelain"]);
        let before = registrations()?;
        assert!(
            before
                .lines()
                .any(|line| line == format!("worktree {}", identity.root))
        );
        std::fs::remove_dir_all(&path)?;

        let close = |id| {
            root_host.close(
                call(&root_host, &caller, id),
                child.agent_id.as_str(),
                AgentCloseOptions::skip_evaluation(false),
            )
        };
        let closed = close("close-with-missing-checkout").await?;
        assert!(closed.error.is_none(), "{closed:?}");
        let [agent] = closed.agents.as_slice() else {
            anyhow::bail!("expected one closed child: {closed:?}");
        };
        assert!(agent.execution_closed);
        assert_eq!(
            agent.worktree_cleanup,
            AgentWorktreeCleanup::NotPresent {
                path: identity.root.clone(),
                registration_present: true,
            }
        );
        assert!(!path.exists());
        // Git may add a "prunable" annotation, but the exact worktree registration is untouched.
        assert!(
            registrations()?
                .lines()
                .any(|line| line == format!("worktree {}", identity.root))
        );

        std::fs::create_dir(&path)?;
        std::fs::write(path.join("replacement.txt"), "keep this directory")?;
        let retry = close("retry-after-path-reappeared").await?;
        assert!(retry.error.is_some(), "{retry:?}");
        assert_eq!(
            std::fs::read_to_string(path.join("replacement.txt"))?,
            "keep this directory"
        );
        Ok(())
    })
    .catch_unwind()
    .await;
    close_fixture(&fixture, result).await
}

#[tokio::test]
async fn acp_worktree_force_close_waits_for_publication_and_external_borrower() -> Result<()> {
    use pl_tool::collaboration::{control::AgentWorktreeCleanup, thread::AgentCloseOptions};
    use std::{
        path::{Path, PathBuf},
        process::Stdio,
    };
    use tokio::io::{AsyncBufReadExt, BufReader};

    let fixture = Fixture::new("replay").await?;
    let runtime = &fixture.runtime;
    let result = std::panic::AssertUnwindSafe(async {
        let root = Path::new(&fixture.workspace.path);
        init_close_test_repo(root)?;
        save_profile_for_workspace(&fixture, crate::AgentWorkspaceMode::Worktree)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let (child, resources, first) =
            Box::pin(spawn_child(&fixture, &owner, &caller, &host, false)).await?;
        let child_id = child.thread_id.as_str();
        let binding = runtime.store.workspace_identity(child_id).await?
            .context("owned ACP worktree binding")?;
        let path = PathBuf::from(&binding.root);
        std::fs::write(path.join("undelivered.txt"), "child commit\n")?;
        git(&path, &["add", "undelivered.txt"])?;
        git(&path, &["commit", "-m", "undelivered change"])?;
        let child_head = git(&path, &["rev-parse", "HEAD"])?;
        let delivery_head = git(root, &["rev-parse", "HEAD"])?;
        assert_ne!(child_head, delivery_head);
        let dirty = path.join("uncommitted.txt");
        std::fs::write(&dirty, "retain until explicitly removed\n")?;

        let force = |id| {
            let close = host.close(
                call(&host, &caller, id), child.agent_id.as_str(),
                AgentCloseOptions::skip_evaluation(true),
            );
            async move {
                tokio::time::timeout(Duration::from_secs(10), close)
                    .await.context("force close did not return with the blocker still held")
            }
        };
        let target = crate::AcpSessionTarget {
            session_id: caller.session_id.to_string(),
            agent_id: child.agent_id.to_string(),
            thread_id: child_id.into(),
            instance: resources.instance,
        };

        wait_for_acknowledged_report(&resources, first.completion_sequence).await?;
        // At the acknowledged idle cut, replace the latest run. Composer
        // releases the member permit but still owns the paused publication.
        let (entered, release) = resources.composer_submit_pause.arm(child_id);
        let composer = runtime.acp().prepare_composer(target.clone(), "force-race".into())?;
        let submission = composer.submit_with_expected_run(
            "publish after refused close".into(),
            Vec::new(),
            Some(crate::AcpRunId { instance: first.run.instance, sequence: first.run.sequence }),
        );
        tokio::pin!(submission);
        tokio::select! {
            result = &mut submission => anyhow::bail!("Composer did not reach publication barrier: {result:?}"),
            arrived = tokio::time::timeout(Duration::from_secs(10), entered) => arrived??,
        }
        assert!(resources.session()?.snapshot().await?.active_run.is_none());
        let refused = force("force-during-publication").await;
        let intent = runtime.store.agent_close(child_id).await;
        let before_release = composer.accepted_receipt();
        // Unblock the real publication before asserting failure, even on regression.
        release.send(()).expect("release Composer publication");
        let submitted = submission.await;
        let error = refused?.expect_err("force must refuse while publication is in flight");
        assert!(error.to_string().contains("pending ACP input publication"), "{error:#}");
        assert!(intent?.is_none());
        assert!(before_release?.is_none());
        assert!(dirty.is_file());
        let admitted = submitted?;
        let completed = completion(&resources, first.completion_sequence).await?;
        assert!(completed.result.is_ok());
        assert_eq!(admitted.run.sequence, completed.run.sequence);

        // An out-of-scope owner has a real assigned workspace lease and a live process
        // in it. Await the process's actual exit before releasing the lease.
        let borrower = "outside-close-tree-borrower";
        let usage = runtime.session_commands.thread_factory.reserve_workspace_use(borrower, &fixture.workspace).await?;
        runtime.session_commands.thread_factory.assign_workspace_identity(&usage, binding).await?;
        let mut process = tokio::process::Command::new("sh")
            .args(["-c", "echo ready; read -r line || :; test -f uncommitted.txt"])
            .current_dir(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut ready = String::new();
        let mut output = BufReader::new(process.stdout.take().context("borrower stdout")?);
        let observed = async {
            tokio::time::timeout(Duration::from_secs(5), output.read_line(&mut ready)).await??;
            anyhow::ensure!(ready.trim() == "ready", "borrower failed to start: {ready:?}");
            let refusal = force("force-with-outside-borrower").await;
            let intent = runtime.store.agent_close(child_id).await?;
            let alive = process.try_wait()?.is_none();
            Ok::<_, anyhow::Error>((refusal, intent, alive))
        }.await;
        // wait() closes stdin, letting the still-owned borrower check its checkout and exit.
        let exit = match tokio::time::timeout(Duration::from_secs(5), process.wait()).await {
            Ok(exit) => exit?,
            Err(error) => {
                process.kill().await?;
                return Err(error).context("borrower did not exit");
            }
        };
        drop(usage);
        let (refused, intent, alive) = observed?;
        let error = refused?.expect_err("force must refuse an out-of-scope borrower");
        assert!(error.to_string().contains(borrower), "{error:#}");
        assert!(intent.is_none() && alive && exit.success());
        assert_eq!(git(&path, &["rev-parse", "HEAD"])?, child_head);
        assert_eq!(std::fs::read_to_string(&dirty)?, "retain until explicitly removed\n");
        assert!(!runtime.store.directory_member(child_id)?.context("ACP child directory")?.agent.explicitly_closed);
        let run = runtime.acp().prompt_session(target, vec![crate::acp_schema::ContentBlock::Text(
            crate::acp_schema::TextContent::new("continue after refused force close"),
        )]).await?;
        let next = completion(&resources, completed.completion_sequence).await?;
        assert!(next.result.is_ok());
        assert_eq!(run.sequence, next.run.sequence);

        // Both content protections would fail, neither is an execution/ownership blocker.
        let closed = force("force-after-borrower-exited").await??;
        assert!(closed.error.is_none(), "{closed:?}");
        assert!(closed.agents[0].execution_closed);
        assert!(matches!(closed.agents[0].worktree_cleanup, AgentWorktreeCleanup::Removed { .. }));
        assert!(!path.exists());
        assert!(!git(root, &["worktree", "list", "--porcelain"])?.contains(child_id));
        assert_eq!(git(root, &["rev-parse", "HEAD"])?, delivery_head);
        Ok(())
    })
    .catch_unwind()
    .await;
    close_fixture(&fixture, result).await
}

#[tokio::test]
async fn acp_parent_joins_five_real_mixed_child_reports() -> Result<()> {
    use any_agent::thread::observe::{
        JoinCondition, ObservationReason, ObserveRequest, ObserveTarget,
    };
    use pl_model::config::{AccountConfig, AccountId};
    use pl_model::model::ModelDefinition;
    use pl_provider_fixture::{FixtureServer, Protocol, ReplyStage, Step};

    for condition in [JoinCondition::All, JoinCondition::Any] {
        let fixture = Fixture::new("mixed-report-join").await?;
        let stages = [ReplyStage::new(), ReplyStage::new()];
        let provider = FixtureServer::start(
            stages.iter().enumerate().map(|(index, stage)| {
                Step::prompt(
                    Protocol::Chat,
                    format!("join-native-{}", index * 2 + 1),
                    index,
                    stage.gated(
                        vec![serde_json::json!({
                            "id":format!("join-response-{index}"),"model":"mixed-native-model",
                            "choices":[{"index":0,"delta":{"role":"assistant","content":"Native done."},"finish_reason":null}],
                        })],
                        vec![serde_json::json!({
                            "id":format!("join-response-{index}"),"model":"mixed-native-model",
                            "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
                            "usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16},
                        })],
                    ),
                )
            }).collect(),
        ).await?;
        let scenario = async {
            save_profile(&fixture)?;
            let account = AccountId::new("join-native-fixture")?;
            let current = fixture.runtime.config_runtime.read()?;
            fixture
                .runtime
                .config_runtime
                .update(current.revision, |config| {
                    let mut config = config.clone();
                    config.models.accounts.insert(
                        account.clone(),
                        AccountConfig::from_explicit_models(
                            pl_model::protocol::providers::openai::compatible_endpoint(
                                "Join Native fixture",
                                provider.base_url(),
                            ),
                            vec![ModelDefinition::compatible("mixed-native-model")],
                        ),
                    );
                    Ok(config)
                })?;
            fixture.runtime.settings().save_user_agent_profile(
                "join-save-native-child".into(),
                None,
                "join-native-child",
                &crate::config::UserAgentProfile {
                    enabled: true,
                    display_name: "Join Native child".into(),
                    description: "Ordinary Native task".into(),
                    when_to_use: "Join reports fixture".into(),
                    workspace_mode: crate::AgentWorkspaceMode::Directory,
                    binding: crate::AgentBinding::Native(crate::NativeAgentConfig {
                        route: Some(crate::NewThreadModelRoute {
                            account_id: account.to_string(),
                            model_id: "mixed-native-model".into(),
                            effort: None,
                        }),
                        system_instructions: Some("Complete the requested task.".into()),
                    }),
                },
            )?;
            change_delegation_defaults(&fixture)?;
            let (owner, caller, host) = host(&fixture, false).await?;
            let resources = owner
                .resident_acp(caller.thread_id.as_str())?
                .context("ACP root")?;
            let core = resources.program_owner.get().context("ACP program owner")?;
            let mut targets = Vec::with_capacity(5);
            for index in 0..5 {
                let request = if index % 2 == 0 {
                    serde_json::json!({
                        "profileId":"acp-child","taskSummary":"ACP report",
                        "message":format!("join-acp-{index}"),
                    })
                } else {
                    serde_json::json!({
                        "profileId":"join-native-child","taskSummary":"Native report",
                        "message":format!("join-native-{index}"),
                        "modelSelection":{"accountId":account,"modelId":"mixed-native-model"},
                    })
                };
                let operation = format!("join-spawn-{index}");
                let spawned = host
                    .spawn(
                        call(&host, &caller, &operation),
                        serde_json::from_value(request)?,
                    )
                    .await?;
                assert!(
                    spawned.receipt.message_accepted,
                    "{:?}",
                    spawned.message_error
                );
                assert_eq!(spawned.receipt.model.is_some(), index % 2 != 0);
                targets.push(ObserveTarget::WakeKey(
                    spawned.receipt.run_ref.context("accepted run")?,
                ));
                if index % 2 != 0 {
                    tokio::time::timeout(Duration::from_secs(10), stages[index / 2].wait_reached())
                        .await?;
                }
            }
            let cancel = tokio_util::sync::CancellationToken::new();
            let mut cursor = None;
            let mut delivered = std::collections::HashSet::new();
            for index in 0..5 {
                if index % 2 == 0 {
                    std::fs::write(fixture.home.path().join(format!("join-acp-{index}")), "")?;
                } else {
                    stages[index / 2].release();
                }
                let all = condition == JoinCondition::All;
                // Before the final ALL target, use a short observation deadline to inspect the
                // published settlements without consuming the accumulated normal reports.
                let observing = if all { &targets[..] } else { &targets[index..] };
                let observation = tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let deadline = (all && index < 4)
                            .then(|| tokio::time::Instant::now() + Duration::from_millis(30));
                        let outcome = core
                            .observe_join(
                                ObserveRequest::new(condition)
                                    .with_targets(observing.to_vec())
                                    .with_cursor(cursor.clone())
                                    .with_deadline(deadline),
                                cancel.clone(),
                            )
                            .await?;
                        if !all || index == 4 {
                            break Ok::<_, anyhow::Error>(outcome);
                        }
                        assert_eq!(outcome.reason, ObservationReason::Deadline);
                        assert!(outcome.batch.events.is_empty());
                        assert!(!outcome.satisfied);
                        if outcome.settled.len() == index + 1 {
                            break Ok(outcome);
                        }
                    }
                })
                .await??;
                if all && index < 4 {
                    continue;
                }
                assert_eq!(observation.reason, ObservationReason::Condition);
                assert_eq!(observation.batch.events.len(), if all { 5 } else { 1 });
                assert_eq!(observation.settled.len(), if all { 5 } else { 1 });
                for (target, settlement) in observing.iter().zip(&observation.settled) {
                    assert_eq!(&settlement.target, target);
                    assert_eq!(
                        settlement.status,
                        any_agent::thread::task::TaskStatus::Succeeded
                    );
                    let reference = settlement
                        .reference
                        .as_deref()
                        .context("frozen report ref")?;
                    assert!(
                        observation
                            .batch
                            .events
                            .iter()
                            .any(|event| event["messageId"] == reference)
                    );
                    assert!(delivered.insert(reference.to_owned()));
                }
                cursor = Some(observation.batch.cursor);
            }
            assert_eq!(delivered.len(), 5);
            let after_ack = core
                .observe_join(
                    ObserveRequest::new(JoinCondition::All)
                        .with_targets(targets)
                        .with_cursor(cursor),
                    cancel,
                )
                .await?;
            assert!(after_ack.batch.events.is_empty());
            Ok(())
        };
        let result = std::panic::AssertUnwindSafe(scenario).catch_unwind().await;
        for index in [0, 2, 4] {
            std::fs::write(fixture.home.path().join(format!("join-acp-{index}")), "")?;
        }
        for stage in stages {
            stage.release();
        }
        let closed = close_fixture(&fixture, result).await;
        let requests = provider.finish().await;
        closed?;
        assert_eq!(requests?.len(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn native_child_rejects_service_replacement_before_hot_and_cold_model_work() -> Result<()> {
    use crate::studio::evaluation_identity::EvaluationGroup;
    use crate::studio::{StudioHostKind, StudioRuntime, StudioRuntimeOptions};
    use pl_model::{
        config::{AccountConfig, AccountId},
        model::ModelDefinition,
    };
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step};

    let fixture = Fixture::new("replay").await?;
    let server_a = FixtureServer::start(vec![Step::prompt(
        Protocol::Chat,
        "before-replacement",
        0,
        Reply::Sse(vec![
            serde_json::json!({"id":"from-a","model":"route-test-model","choices":[{"index":0,"delta":{"role":"assistant","content":"Completed by A."},"finish_reason":null}]}),
            serde_json::json!({"id":"from-a","model":"route-test-model","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}}),
        ]),
    )]).await?;
    let server_b = FixtureServer::start(Vec::new()).await?;
    let runtime = &fixture.runtime;
    let account_id = AccountId::new("rebound-child-fixture")?;

    let first = std::panic::AssertUnwindSafe(Box::pin(async {
        let initial = runtime.config_runtime.read()?;
        runtime.config_runtime.update(initial.revision, |config| {
            let mut config = config.clone();
            for account in config.models.accounts.values_mut() {
                account.base_url = "http://127.0.0.1:9".into();
                account.bearer_token = Some("isolated-root-token".into());
                account.bearer_token_env = None;
            }
            config.models.accounts.insert(account_id.clone(), AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint("Fixture A", server_a.base_url()),
                vec![ModelDefinition::compatible("route-test-model")],
            ));
            Ok(config)
        })?;
        runtime.settings().save_user_agent_profile(
            "save-rebind-child".into(), None, "rebind-child",
            &crate::config::UserAgentProfile {
                enabled: true,
                display_name: "Rebind child".into(),
                description: "Native task".into(),
                when_to_use: "Check the same service across continuations".into(),
                workspace_mode: crate::AgentWorkspaceMode::Directory,
                binding: crate::AgentBinding::Native(crate::NativeAgentConfig {
                    route: Some(crate::NewThreadModelRoute {
                        account_id: account_id.to_string(), model_id: "route-test-model".into(), effort: None,
                    }),
                    system_instructions: Some("Complete the task.".into()),
                }),
            },
        )?;
        let settings = runtime.config_runtime.read()?.config;
        let (owner, parent, host) = Box::pin(host_with_model(&fixture, true, Some(settings))).await?;
        let spawned = Box::pin(host.spawn(
            call(&host, &parent, "spawn-rebind-child"),
            serde_json::from_value::<AgentSpawn>(serde_json::json!({
                "profileId": "rebind-child", "taskSummary": "Check stable service", "message": "before-replacement",
            }))?,
        )).await?;
        anyhow::ensure!(spawned.receipt.message_accepted, "{:?}", spawned.message_error);
        let target = crate::AgentId::new(spawned.receipt.agent_id)?;
        let child = runtime.workspaces.directory_state
            .member_identity(&parent.session_id, &target)
            .context("saved Native child")?;
        let child_handle = owner.observed_thread(child.thread_id.as_str()).context("hot Native child")?;
        let confirmed_turn = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(turn) = owner.current_terminal_turn(child.thread_id.as_str())
                    && turn.state.is_terminal()
                {
                    return turn.id.clone();
                }
                tokio::task::yield_now().await;
            }
        }).await.context("child terminal report did not settle")?;
        let frozen = EvaluationGroup::saved(&child_handle.snapshot())?.context("frozen service A")?;
        assert_eq!(server_a.live_status().accepted, 1);
        let rating = Box::pin(owner.evaluate_agent(parent.thread_id.to_string(), crate::EvaluateAgentRequest {
            target: child.thread_id.to_string(),
            evaluation: crate::AgentEvaluationInput {
                expected_turn_id: confirmed_turn.clone(),
                expected_revision: 0,
                task_category: crate::AgentTaskCategory::Coding,
                outcome: crate::AgentEvaluationOutcome::NotRated,
                quality: None,
                instruction_following: None,
                comment: "Bound to the original service.".into(),
            },
        })).await?;
        assert_eq!(rating.evaluation.revision, 1);
        child_handle.flush().await?;

        let update_route = |base_url: String| -> Result<()> {
            let current = runtime.config_runtime.read()?;
            runtime.config_runtime.update(current.revision, |config| {
                let mut config = config.clone();
                let account = config.models.accounts.get_mut(&account_id).expect("fixture inserted the test account");
                account.base_url = base_url;
                account.bearer_token = Some("rotated-fixture-token".into());
                Ok(config)
            })?;
            Ok(())
        };
        update_route(server_a.base_url())?;
        let refreshed = owner.prepare_native_input(child.thread_id.as_str(), &child_handle).await?;
        assert_eq!(refreshed.endpoint.base_url, server_a.base_url());
        assert_eq!(refreshed.endpoint.bearer_token.as_deref(), Some("rotated-fixture-token"));

        update_route(server_b.base_url())?;
        let error = host.send(call(&host, &parent, "hot-mismatch"), AgentMessage {
            id: "hot-mismatch".into(), target: target.to_string(), message: "hot-mismatch".into(),
        })
            .await.expect_err("a resident child must not run against service B");
        assert!(anyhow::Error::new(error).chain().any(|reason| reason.to_string().contains("frozen evaluation identity")));
        assert_eq!(server_b.live_status().total, 0);
        assert_eq!(owner.current_terminal_turn(child.thread_id.as_str()).unwrap().id, confirmed_turn);
        Ok::<_, anyhow::Error>((parent, child, frozen, rating.evaluation))
    })).catch_unwind().await;
    let (parent, child, frozen, evaluation) = match first {
        Ok(Ok(result)) => {
            close_fixture(&fixture, Ok(Ok(()))).await?;
            result
        }
        Ok(Err(error)) => return close_fixture(&fixture, Ok(Err(error))).await,
        Err(panic) => return close_fixture(&fixture, Err(panic)).await,
    };

    let reopened = Box::pin(StudioRuntime::initialize(StudioRuntimeOptions {
        studio_home: Some(fixture.home.path().join("studio")),
        host: StudioHostKind::Test,
        ..StudioRuntimeOptions::desktop()
    }))
    .await?;
    let result = std::panic::AssertUnwindSafe(Box::pin(async {
        let parent_thread = reopened
            .ensure_thread_owner(parent.thread_id.as_str())
            .await?;
        let owner = reopened
            .session_of(parent.thread_id.as_str())
            .context("reopened parent owner")?;
        let resources = owner.native_resources(&parent_thread)?;
        let profiles = reopened.config_runtime.agent_profiles_snapshot()?;
        let delegation = crate::studio::delegation::saved(&parent_thread.snapshot())?
            .context("parent delegation")?;
        let host = owner.native_agent_host(&parent, &resources, &profiles, delegation)?;
        assert!(owner.observed_thread(child.thread_id.as_str()).is_none());
        let error = host
            .send(
                call(&host, &parent, "cold-mismatch"),
                AgentMessage {
                    id: "cold-mismatch".into(),
                    target: child.agent_id.to_string(),
                    message: "cold-mismatch".into(),
                },
            )
            .await
            .expect_err("cold activation must not continue against service B");
        assert!(
            anyhow::Error::new(error)
                .chain()
                .any(|reason| reason.to_string().contains("frozen evaluation identity"))
        );
        let restored = owner
            .observed_thread(child.thread_id.as_str())
            .context("cold child restored without model")?;
        assert!(
            !restored.snapshot().model_available,
            "cold restore itself must leave the model unbound"
        );
        assert_eq!(
            server_b.live_status().total,
            0,
            "service B never executed the child"
        );
        let saved = reopened
            .store
            .product()
            .evaluations()
            .page(&frozen.storage_group(), std::num::NonZeroU32::MIN)
            .await?
            .evaluations;
        assert_eq!(saved, [evaluation]);
        let read = serde_json::from_value(
            serde_json::json!({"target":child.agent_id, "evaluationOnly":true}),
        )?;
        let result = host
            .read_agent_session(call(&host, &parent, "read-original-evaluation"), read)
            .await?;
        let result = serde_json::to_value(result)?;
        assert_eq!(result["evaluation"]["comment"], saved[0].comment);
        // The original result is still readable despite rejection of a new binding.
        let read = serde_json::from_value(serde_json::json!({"target":child.agent_id}))?;
        let result = host
            .read_agent_session(call(&host, &parent, "read-original-history"), read)
            .await?;
        assert!(serde_json::to_string(&result)?.contains("Completed by A."));
        Ok(())
    }))
    .catch_unwind()
    .await;
    let closed = close_runtime(&reopened, &fixture.workspace.id, result).await;
    let report_a = server_a.finish().await;
    let report_b = server_b.finish().await;
    closed?;
    assert_eq!(report_a?.len(), 1);
    assert!(report_b?.is_empty());
    Ok(())
}
