//! Real collaboration paths; only the external ACP peer is replaced.
mod automatic_roles;

use crate::acp_transport_fixture::AcpTransportFixture as Fixture;
use crate::session::{SessionRuntime, StudioAgentHost};
use crate::studio::runtime::discovery_fixture;
use crate::{AcpOpenIntent, OpenAcpSessionRequest};
use anyhow::{Context, Result};
use futures::FutureExt;
use pl_tool::collaboration::control::{AgentCallContext, ControlError};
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
        "[child_report] childId={} outcome=completed contentState={}\nreportRef={}\nrunRef={}\nbackend=acp runInstance={} runSequence={} generation={} completionSequence={} status={}{}\n\n{}",
        child.agent_id,
        content_state,
        expected_id,
        crate::session::run_ref::acp(
            &resources.generation,
            completed.run.instance,
            completed.run.sequence
        ),
        completed.run.instance,
        completed.run.sequence,
        resources.generation,
        completed.completion_sequence,
        status_text,
        if completed.truncated {
            " truncated=true"
        } else {
            ""
        },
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
    save_acp_profile(fixture, "acp-child", "business-peer", workspace_mode)
}

fn save_acp_profile(
    fixture: &Fixture,
    profile_id: &str,
    account_id: &str,
    workspace_mode: crate::AgentWorkspaceMode,
) -> Result<()> {
    fixture.runtime.settings().save_user_agent_profile(
        format!("save-{profile_id}"),
        None,
        profile_id,
        &crate::config::UserAgentProfile {
            enabled: true,
            display_name: "ACP child".into(),
            description: "Ordinary ACP task".into(),
            when_to_use: "External coding task".into(),
            binding: crate::AgentBinding::Acp(crate::AcpAgentConfig {
                account_id: account_id.into(),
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
        use pl_model::model::CatalogModel;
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
                        vec![CatalogModel::compatible("catalog-native-model")],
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

pub(super) async fn host(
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
    assert_eq!(result.receipt.backend, crate::AgentBackendKind::Acp);
    assert!(result.receipt_wake.is_none());
    assert!(result.receipt.observation_error.is_none());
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
    assert_eq!(
        result.receipt.run_ref,
        Some(crate::session::run_ref::acp(
            &resources.generation,
            first.run.instance,
            first.run.sequence,
        ))
    );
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
        assert_eq!(host.delegation().mode, crate::DelegationMode::Profile);
        let profiles = host
            .list_agent_profiles(call(&host, &caller, "fixed-profiles"))
            .await?;
        let profiles = profiles["profiles"]
            .as_array()
            .context("list_agent_profiles profiles array")?;
        assert!(profiles.iter().all(|p| p.get("binding").is_none()));
        assert_eq!(
            profiles
                .iter()
                .filter(|p| p["definition"]["definitionId"] == "acp-child")
                .count(),
            1,
            "fixed mode retains the saved role once"
        );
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
    let result = std::panic::AssertUnwindSafe(Box::pin(scenario))
        .catch_unwind()
        .await;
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
                assert_eq!(
                    first_detail["summary"],
                    format!(
                        "[child_report] childId={agent} outcome=completed contentState=complete"
                    )
                );
                let slice = host
                    .read_agent_session(
                        call(&host, &caller, "read-first-report-page"),
                        serde_json::from_value(serde_json::json!({
                            "target": agent, "reportRef": first_ref, "maxBytes": 6
                        }))?,
                    )
                    .await?;
                let slice = serde_json::to_value(slice)?;
                assert_eq!(slice["content"], "actual");
                assert_eq!(slice["nextOffset"], 6);
                assert_eq!(slice["truncated"], true);
                assert_eq!(slice["status"], "available");
                let rows = host
                    .list(call(&host, &caller, "list"))
                    .await
                    .context("list after first ACP completion and Native inbox handoff")?;
                let row = rows
                    .iter()
                    .find(|row| row["id"] == agent.as_str())
                    .context("child row")?;
                assert_eq!(row["lastCompleted"]["summary"], "actual answer");
                assert_eq!(row["backend"], "acp");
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
                assert!(send.observation_error.is_none());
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
            assert_eq!(row["residency"], "cold");
            assert_eq!(row["lifecycle"]["kind"], "open");
            assert_eq!(row["activity"]["kind"], "unknown");
            assert_eq!(row["actions"], serde_json::json!(["send", "close"]));
            assert!(row.get("pendingInputs").is_none() && row.get("runningTasks").is_none());
            assert_eq!(row["backend"], "acp");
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
async fn open_session_rejects_explicitly_closed_acp_child() -> Result<()> {
    with_mixed_root(false, |fixture, owner, caller, host| {
        Box::pin(async move {
            let (child, resources, first) =
                spawn_child(fixture, &owner, &caller, &host, false).await?;
            wait_for_acknowledged_report(&resources, first.completion_sequence).await?;
            let directory_target = crate::AcpSessionTarget {
                session_id: caller.session_id.to_string(),
                agent_id: child.agent_id.to_string(),
                thread_id: child.thread_id.to_string(),
                instance: 0,
            };
            let live = fixture
                .runtime
                .acp()
                .read_agent_info(directory_target.clone())
                .await?;
            assert!(live.is_child && live.is_live);
            assert_eq!(
                live.agent_id.as_deref(),
                Some(directory_target.agent_id.as_str())
            );
            drop(resources);

            let result = host
                .close(
                    call(&host, &caller, "close"),
                    child.agent_id.as_str(),
                    pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
                )
                .await?;
            assert!(result.error.is_none(), "{result:?}");
            assert!(result.agents[0].execution_closed);

            let rows = host.list(call(&host, &caller, "after-close")).await?;
            let member = rows
                .iter()
                .find(|row| row["id"] == child.agent_id.as_str())
                .context("closed child")?;
            assert_eq!(member["lifecycle"]["kind"], "closed", "{member}");
            assert_eq!(member["residency"], "cold");
            assert_eq!(member["actions"], serde_json::json!([]));

            let closed = fixture
                .runtime
                .acp()
                .read_agent_info(directory_target)
                .await?;
            assert!(closed.is_child);
            assert_eq!(closed.connection_status, "cold");
            assert!(!closed.is_live);

            let opened = fixture
                .runtime
                .acp()
                .open_session(OpenAcpSessionRequest {
                    account_id: "business-peer".into(),
                    expected_connection_revision: fixture.revision,
                    workspace_id: fixture.workspace.id.clone(),
                    thread_id: Some(child.thread_id.to_string()),
                    intent: AcpOpenIntent::Load {
                        session_id: "remote-one".into(),
                    },
                })
                .await;
            let Err(error) = opened else {
                anyhow::bail!("open_session reopened the explicitly closed ACP child");
            };
            let failure = error
                .downcast_ref::<crate::AcpBusinessFailure>()
                .with_context(|| format!("expected typed ACP failure, got {error:#}"))?;
            assert_eq!(failure.kind, crate::AcpBusinessFailureKind::Closed);
            Ok(())
        })
    })
    .await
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
assert!(serde_json::from_value::<AgentSpawn>(serde_json::json!({
    "profileId":"acp-child", "taskSummary":"Old options", "message":"task", "acpConfig":[]
})).is_err());
for field in [
    serde_json::json!({"parallel":true}),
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
    use pl_model::model::CatalogModel;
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
            vec![CatalogModel::compatible("mixed-native-model")],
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
    assert!(detail["summary"].as_str().is_some_and(|summary| summary.contains("outcome=failed")));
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
    use pl_model::model::CatalogModel;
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
            vec![CatalogModel::compatible("mixed-native-model")],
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
    let report_context = "[child_report] childId=acp-worker-1 outcome=completed contentState=complete\nreportRef=studio.acp.12:acp-worker-1:gen-1:1\nrunRef=run.acp.v1.5:gen-1:7:1\nbackend=acp runInstance=7 runSequence=1 generation=gen-1 completionSequence=1 status=endTurn\n\nacp done";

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
        let root_head = git(root, &["rev-parse", "HEAD"])?;
        git(&parent_path, &["switch", "-c", "unmerged-acp-parent"])?;
        git(&parent_path, &["commit", "--allow-empty", "-m", "ACP parent-only commit"])?;
        let parent_head = git(&parent_path, &["rev-parse", "HEAD"])?;
        assert_ne!(parent_head, root_head);
        assert!(git(&parent_path, &["status", "--porcelain"])?.is_empty());

        let close = |id| {
            root_host.close(
                call(&root_host, &caller, id), parent.agent_id.as_str(),
                pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
            )
        };
        let untracked = child_path.join("untracked.txt");
        std::fs::write(&untracked, "grandchild work to preserve\n")?;
        let error = close("refuse-entire-subtree").await.expect_err("grandchild is dirty");
        assert!(error.to_string().contains("uncommitted or untracked changes"), "{error:#}");
        assert!(runtime.store.agent_close(parent_id).await?.is_none());
        assert!(runtime.store.agent_close(child_id).await?.is_none());
        assert!(child_path.is_dir() && parent_path.is_dir());
        assert_eq!(std::fs::read_to_string(&untracked)?, "grandchild work to preserve\n");
        std::fs::remove_file(&untracked)?;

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
        let grant = intent.git.context("exact remove grant")?;
        assert!(intent.execution_closed && grant.phase == pl_studio_storage::agent_close::RemovalPhase::CheckoutRequested);
        let root_identity = runtime.store.workspace_identity(&intent.root_id).await?.context("frozen root workspace")?;
        assert_eq!(grant.delivery, root_identity);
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
        let registrations = git(root, &["worktree", "list", "--porcelain"])?;
        for id in [child_id, parent_id] {
            let record = runtime.store.agent_close(id).await?.context("completed close record")?;
            let grant = record.git.context("completed Git grant")?;
            assert_eq!(grant.phase, pl_studio_storage::agent_close::RemovalPhase::Complete);
            assert_eq!(grant.delivery, root_identity);
            assert!(!registrations.contains(id));
        }
        assert_eq!(git(root, &["rev-parse", "HEAD"])?, root_head);
        assert_eq!(git(root, &["rev-parse", "refs/heads/unmerged-acp-parent"])?, parent_head);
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

        // Path names alone exceed the 128 KiB full status limit, without deep paths.
        let suffix = "x".repeat(96);
        for index in 0..1500 {
            std::fs::write(path.join(format!("bulk-{index:04}-{suffix}")), b"untracked\n")?;
        }

        // Force skips content enumeration, not the Git lock. A definite refusal
        // must still let us re-prove the checkout without reading full status.
        let checkout = path.to_str().context("fixture checkout path")?;
        git(root, &["worktree", "lock", checkout])?;
        let locked = force("force-while-git-locked").await??;
        assert!(locked.error.as_ref().is_some_and(|error| error.message.contains("locked worktree")), "{locked:?}");
        assert!(locked.agents[0].execution_closed);
        assert!(dirty.is_file());
        assert!(path.join(format!("bulk-1499-{suffix}")).is_file());
        let blocked = runtime.store.agent_close(child_id).await?.context("close blocked by Git lock")?;
        assert_eq!(
            blocked.git.context("retryable locked Git grant")?.phase,
            pl_studio_storage::agent_close::RemovalPhase::Preflight
        );
        git(root, &["worktree", "unlock", checkout])?;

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
    use pl_model::model::CatalogModel;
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
                            vec![CatalogModel::compatible("mixed-native-model")],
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
async fn acp_peer_host_mcp_http_joins_and_reads_mixed_child_reports() -> Result<()> {
    peer_host_mcp_mixed_reports("collaboration-http", crate::HostMcpSource::External).await
}

#[tokio::test]
async fn acp_peer_host_mcp_stdio_joins_and_reads_mixed_child_reports() -> Result<()> {
    use sha2::{Digest, Sha256};

    let payload = tokio::task::spawn_blocking(Fixture::cargo_host_mcp_binary).await??;
    let bundle = tempfile::tempdir()?;
    let target = format!("{}-unknown-linux-gnu", std::env::consts::ARCH);
    let directory = bundle.path().join(&target);
    std::fs::create_dir(&directory)?;
    std::fs::write(
        directory.join("pl-studio-mcp.zst"),
        zstd::bulk::compress(&payload, 1)?,
    )?;
    std::fs::write(
        directory.join("pl-studio-mcp.metadata.json"),
        serde_json::to_vec(&serde_json::json!({
            "target": target,
            "sha256": hex::encode(Sha256::digest(&payload)),
        }))?,
    )?;
    peer_host_mcp_mixed_reports(
        "collaboration-stdio",
        crate::HostMcpSource::Bundled(bundle.path().into()),
    )
    .await
}

fn save_host_mcp_native_profile(fixture: &Fixture, base_url: String) -> Result<()> {
    use pl_model::config::{AccountConfig, AccountId};
    use pl_model::model::CatalogModel;

    let account = AccountId::new("host-mcp-native-fixture")?;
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
                        "Host MCP Native fixture",
                        base_url,
                    ),
                    vec![CatalogModel::compatible("mixed-native-model")],
                ),
            );
            Ok(config)
        })?;
    fixture.runtime.settings().save_user_agent_profile(
        "save-host-mcp-native".into(),
        None,
        "host-mcp-native",
        &crate::config::UserAgentProfile {
            enabled: true,
            display_name: "Host MCP Native child".into(),
            description: "Ordinary Native task".into(),
            when_to_use: "Host MCP mixed reports fixture".into(),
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
    Ok(())
}

#[tokio::test]
async fn native_root_automatically_dispatches_both_backends_without_an_acp_preset() -> Result<()> {
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step};
    use serde_json::{Value, json};

    let fixture = Fixture::new("delegation-model").await?;
    let steps = [
        ("Native sibling task", "Native sibling answer"),
        ("Native sibling follow-up", "Native follow-up answer"),
    ].into_iter().enumerate().map(|(index, (message, answer))| Step::prompt(
        Protocol::Chat, message, index,
        Reply::Sse(vec![
            json!({
                "id":format!("native-mixed-{index}"), "model":"mixed-native-model",
                "choices":[{"index":0,"delta":{"role":"assistant","content":answer},"finish_reason":null}],
            }),
            json!({
                "id":format!("native-mixed-{index}"), "model":"mixed-native-model",
                "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16},
            }),
        ]),
    )).collect();
    let provider = FixtureServer::start(steps).await?;
    let scenario = async {
        change_delegation_defaults(&fixture)?;
        save_host_mcp_native_profile(&fixture, provider.base_url())?;
        let mut model = discovery_fixture::configuration(&provider)?;
        let fixture_account = pl_model::config::AccountId::new("host-mcp-native-fixture")?;
        let accounts = fixture
            .runtime
            .config_runtime
            .read()?
            .config
            .models
            .accounts;
        model.models.accounts.insert(
            fixture_account.clone(),
            accounts
                .get(&fixture_account)
                .context("Native child provider")?
                .clone(),
        );
        let (owner, caller, host) = Box::pin(host_with_model(&fixture, true, Some(model))).await?;
        assert_eq!(host.delegation().mode, crate::DelegationMode::Automatic);
        assert_eq!(
            host.delegation().preference,
            crate::DelegationPreference::Economy
        );
        let profiles = host
            .list_agent_profiles(call(&host, &caller, "profiles"))
            .await?;
        let profiles = profiles["profiles"]
            .as_array()
            .context("list_agent_profiles profiles array")?;
        let list = host
            .list_delegation_models(call(&host, &caller, "models"), Default::default())
            .await?;
        let mut selected = Vec::new();
        for (name, model_id, effort, protocol) in [
            (
                "Host MCP Native fixture",
                "mixed-native-model",
                None,
                crate::AgentBackendKind::Native,
            ),
            (
                "Fixture peer",
                "gemini-helium",
                Some("deep"),
                crate::AgentBackendKind::Acp,
            ),
        ] {
            let account = list
                .accounts
                .iter()
                .find(|account| account.account_name == name)
                .with_context(|| format!("missing {name} candidates: {:?}", list.accounts))?;
            let candidate = account
                .models
                .iter()
                .find(|model| model.model_id == model_id)
                .with_context(|| format!("missing {name}/{model_id}"))?;
            if let Some(effort) = effort {
                assert!(
                    candidate
                        .reasoning_efforts
                        .iter()
                        .any(|choice| choice == effort)
                );
                assert_eq!(
                    account.profile_ids,
                    ["executor", "explorer", "worktree_executor"]
                );
            } else {
                assert!(candidate.reasoning_efforts.is_empty());
            }
            let profile = profiles
                .iter()
                .find(|p| p["definition"]["definitionId"] == "executor")
                .context("missing shared executor")?;
            assert_eq!(profile["workspaceMode"], "directory");
            assert!(profile.get("binding").is_none());
            assert!(account.profile_ids.iter().any(|id| id == "executor"));
            let capabilities = account
                .profile_capabilities
                .get("executor")
                .context("missing account-specific executor capabilities")?;
            for capability in ["writablePaths", "evaluation", "fork"] {
                assert_eq!(
                    capabilities.iter().any(|id| id == capability),
                    protocol == crate::AgentBackendKind::Native,
                    "{name}: {capability}"
                );
            }
            selected.push(("executor", &account.account_id, &candidate.model_id, effort));
        }
        let batch = host
            .get_delegation_models(
                call(&host, &caller, "details"),
                crate::GetDelegationModelsRequest {
                    models: selected
                        .iter()
                        .map(|(_, account, model, _)| crate::GetDelegationModelRequest {
                            account_id: account.as_str().to_owned(),
                            model_id: model.as_str().to_owned(),
                        })
                        .collect(),
                    evaluation_page: None,
                },
            )
            .await?;
        assert_eq!(batch.results.len(), 2);
        for ((_, account, model, effort), entry) in selected.iter().zip(&batch.results) {
            let crate::DelegationModelResult::Found {
                account_id,
                model_id,
                detail,
            } = entry
            else {
                anyhow::bail!("missing mixed selector detail: {entry:?}");
            };
            assert_eq!((account_id, model_id), (*account, *model));
            assert!(detail.available);
            assert_eq!(
                detail.descriptor.transport.protocol == "acp",
                effort.is_some()
            );
            if let Some(effort) = effort {
                let reasoning = detail
                    .descriptor
                    .reasoning
                    .as_ref()
                    .context("ACP effort choices")?;
                assert!(reasoning.candidates.iter().any(|choice| choice == *effort));
            }
        }

        let request = |index: usize, message: &str| -> Result<AgentSpawn> {
            let (profile, account, model, effort) = selected[index];
            Ok(serde_json::from_value(json!({
                "profileId":profile, "taskSummary":message, "message":message,
                "modelSelection":{"accountId":account,"modelId":model,"effort":effort},
            }))?)
        };
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        for (label, field) in [
            ("restricted", json!({"writablePaths":[]})),
            ("user-native", json!({"profileId":"host-mcp-native"})),
            (
                "reviewer",
                json!({"profileId":"reviewer","reviewTargetAgentId":"target"}),
            ),
            (
                "explorer-fork",
                json!({"profileId":"explorer","handoff":{"context":"fork"}}),
            ),
            (
                "worktree-paths",
                json!({"profileId":"worktree_executor","writablePaths":[]}),
            ),
            ("fork", json!({"handoff":{"context":"fork"}})),
            (
                "old-profile",
                json!({"profileId":"automatic-acp:business-peer"}),
            ),
        ] {
            let (_, account, model, effort) = selected[1];
            let mut denied = json!({
                "profileId":"executor", "taskSummary":"Check admission", "message":"No prompt",
                "modelSelection":{"accountId":account, "modelId":model, "effort":effort}
            });
            denied
                .as_object_mut()
                .unwrap()
                .extend(field.as_object().unwrap().clone());
            assert!(
                Box::pin(host.spawn(call(&host, &caller, label), serde_json::from_value(denied)?))
                    .await
                    .is_err(),
                "{label}"
            );
        }
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        assert_eq!(host.list(call(&host, &caller, "admission")).await?.len(), 1);
        let mut acp_request = request(1, "ACP sibling task")?;
        acp_request.parallel = Some(true);
        let acp_spawned =
            Box::pin(host.spawn(call(&host, &caller, "acp-sibling"), acp_request)).await?;
        assert_eq!(acp_spawned.receipt.backend, crate::AgentBackendKind::Acp);
        assert!(acp_spawned.receipt_wake.is_some());
        assert!(
            acp_spawned.receipt.message_accepted,
            "{:?}",
            acp_spawned.message_error
        );
        let acp = published_spawn_identity(&fixture, &caller, &acp_spawned)?;
        let resources = owner
            .resident_acp(acp.thread_id.as_str())?
            .context("ACP sibling")?;
        let done = completion(&resources, 0).await?;
        assert_eq!(
            acp_spawned.receipt.run_ref,
            Some(crate::session::run_ref::acp(
                &resources.generation,
                done.run.instance,
                done.run.sequence,
            ))
        );
        let acp_ref =
            native_inbox_report(&fixture.runtime, &caller, &acp, &resources, &done).await?;
        wait_for_acknowledged_report(&resources, done.completion_sequence).await?;
        let native = Box::pin(host.spawn(
            call(&host, &caller, "native-sibling"),
            request(0, "Native sibling task")?,
        ))
        .await?;
        assert_eq!(native.receipt.backend, crate::AgentBackendKind::Native);
        assert!(
            native.receipt.message_accepted,
            "{:?}",
            native.message_error
        );
        let child = published_spawn_identity(&fixture, &caller, &native)?;
        let root = owner
            .observed_thread(caller.thread_id.as_str())
            .context("Native parent")?;
        let source = format!("studio.child:{}", child.thread_id);
        let native_report = |run_ref: String| {
            let mut snapshots = root.subscribe();
            let source = &source;
            tokio::time::timeout(Duration::from_secs(15), async move {
                while let Some(snap) = snapshots.next().await {
                    let mut report = None;
                    for item in snap
                        .inbox
                        .iter()
                        .filter(|item| item.message.source_id == source.as_str())
                    {
                        let payload: Value = serde_json::from_str(item.message.payload.content())?;
                        if payload["runRefs"] == json!([run_ref]) {
                            assert!(
                                report.replace(item.message.id.clone()).is_none(),
                                "duplicate Native terminal report"
                            );
                        }
                    }
                    if let Some(report) = report {
                        return Ok(report);
                    }
                }
                anyhow::bail!("Native root closed before receiving the sibling report")
            })
        };
        let read_answer = |target: String, report_ref: String, answer: &str| {
            let host = &host;
            let caller = &caller;
            let answer = answer.to_owned();
            async move {
                let read = host
                    .read_agent_session(
                        call(host, caller, &format!("read-{report_ref}")),
                        serde_json::from_value(json!({"target":target,"reportRef":report_ref}))?,
                    )
                    .await?;
                let read = serde_json::to_value(read)?;
                assert_eq!(read["reportRef"], report_ref);
                assert_eq!(read["status"], "available");
                assert!(
                    read["content"]
                        .as_str()
                        .is_some_and(|text| text.contains(answer.as_str()))
                );
                Ok::<_, anyhow::Error>(())
            }
        };
        let native_ref =
            native_report(native.receipt.run_ref.context("Native first run")?).await??;
        assert_ne!(native_ref, acp_ref);
        read_answer(
            child.agent_id.to_string(),
            native_ref,
            "Native sibling answer",
        )
        .await?;
        read_answer(acp.agent_id.to_string(), acp_ref, "actual answer").await?;

        let send = |target: &crate::AgentThreadIdentity, message: &str| {
            host.send(
                call(&host, &caller, message),
                AgentMessage {
                    id: message.into(),
                    target: target.agent_id.to_string(),
                    message: message.into(),
                },
            )
        };
        let acp_sent = send(&acp, "ACP sibling follow-up").await?;
        assert!(acp_sent.observation_error.is_none());
        assert!(acp_sent.receipt_wake.is_some());
        let followed = completion(&resources, done.completion_sequence).await?;
        assert_eq!(
            acp_sent.run_ref,
            crate::session::run_ref::acp(
                &resources.generation,
                followed.run.instance,
                followed.run.sequence
            )
        );
        let acp_followup =
            native_inbox_report(&fixture.runtime, &caller, &acp, &resources, &followed).await?;
        wait_for_acknowledged_report(&resources, followed.completion_sequence).await?;
        read_answer(acp.agent_id.to_string(), acp_followup, "actual answer").await?;
        let native_sent = send(&child, "Native sibling follow-up").await?;
        let native_followup = native_report(native_sent.run_ref).await??;
        read_answer(
            child.agent_id.to_string(),
            native_followup,
            "Native follow-up answer",
        )
        .await?;

        for identity in [&acp, &child] {
            let closed = host
                .close(
                    call(&host, &caller, &format!("close-{}", identity.agent_id)),
                    identity.agent_id.as_str(),
                    pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
                )
                .await?;
            assert!(
                closed.error.is_none() && closed.agents[0].execution_closed,
                "{closed:?}"
            );
            assert!(
                owner
                    .child_wake_bindings(identity.thread_id.as_str())
                    .is_empty()
            );
        }
        assert!(
            root.snapshot().execution.is_none(),
            "idle parent must not be prompted"
        );
        let sessions = peer_prompt_sessions(&fixture)?;
        assert_eq!(sessions.len(), 2);
        assert_eq!(
            sessions[0], sessions[1],
            "follow-up must reach the same ACP peer session"
        );
        let prompts = read_peer_log(&fixture, "business-prompts.jsonl")?;
        let applied = read_peer_log(&fixture, "delegation-configs.jsonl")?;
        assert_eq!(prompts.len(), 2);
        for (prompt, expected) in prompts
            .iter()
            .zip(["ACP sibling task", "ACP sibling follow-up"])
        {
            assert!(
                prompt
                    .as_array()
                    .context("ACP content blocks")?
                    .iter()
                    .any(|part| part["text"] == expected)
            );
        }
        assert_eq!(
            applied,
            [
                json!([sessions[0], "engine-choice", "gemini-helium"]),
                json!([sessions[0], "depth-choice", "deep"]),
            ]
        );
        Ok(())
    };
    let result = std::panic::AssertUnwindSafe(scenario).catch_unwind().await;
    let closed = close_fixture(&fixture, result).await;
    let requests = provider.finish().await;
    closed?;
    let requests = requests?;
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|request| request.body["model"] == "mixed-native-model")
    );
    Ok(())
}

fn read_peer_log(fixture: &Fixture, name: &str) -> Result<Vec<serde_json::Value>> {
    std::fs::read_to_string(fixture.home.path().join(name))?
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

const REFRESH_ACP_ACCOUNT: &str = "catalog-added-peer";
const REFRESH_ACP_QUERY: &str = r#"--! wake_ms=-1
local profiles = tools.list_agent_profiles{}
local list = tools.list_delegation_models{}
local profile, account = false, false
for _, p in ipairs(profiles.profiles) do
  if p.definition.definitionId == "executor"
      and p.workspaceMode == "directory"
      and p.binding == nil then profile = p end
end
for _, a in ipairs(list.accounts) do
  if a.accountName == "Catalog-added fixture peer" then account = a end
end
return {profile=profile, account=account}"#;

async fn native_refresh_probe(
    thread: &any_agent::thread::AgentHost,
    provider: &mut pl_provider_fixture::FixtureServer,
    tool: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value> {
    use any_agent::{
        context::ContextContent,
        thread::{ModelStepLimit, TurnInput, TurnOutcome},
    };
    use pl_provider_fixture::{
        Protocol, RealtimeToolCall, Reply, Step, responses_text, responses_tool_calls,
    };

    let index = provider.live_status().expected_steps;
    let turn = format!("refresh-acp-turn-{index}");
    let call = format!("refresh-acp-call-{index}");
    let marker = if tool == "api" {
        "\"unavailableIds\""
    } else {
        "\"account\""
    };
    provider.extend_script(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            &turn,
            index,
            Reply::Sse(responses_tool_calls(
                &format!("refresh-acp-response-{index}"),
                "standalone-model",
                &[RealtimeToolCall {
                    item_id: &call,
                    call_id: &call,
                    name: tool,
                    arguments: args.to_string(),
                }],
            )),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            &call,
            marker,
            index + 1,
            Reply::Sse(responses_text(
                "catalog observed",
                &format!("refresh-acp-done-{index}"),
                "standalone-model",
            )),
        ),
    ]);
    let cancellation = tokio_util::sync::CancellationToken::new();
    let _cancel_on_drop = cancellation.clone().drop_guard();
    let done = tokio::time::timeout(
        Duration::from_secs(10),
        thread.run_turn(TurnInput {
            turn_id: turn.clone(),
            attempt_prefix: turn.clone(),
            content: vec![ContextContent::Text { text: turn.into() }],
            max_model_steps: ModelStepLimit::Unlimited,
            cancellation,
        }),
    )
    .await??;
    assert_eq!(done.outcome, TurnOutcome::Completed);
    assert_eq!(done.model_steps, 2);
    let output = provider
        .recorded()
        .iter()
        .rev()
        .find_map(|request| pl_provider_fixture::observed_tool_output(&request.body, &call))
        .context("provider must see the installed tool result")?;
    Ok(serde_json::from_str(&output)?)
}

fn spawn_branches(api: &serde_json::Value) -> Result<&[serde_json::Value]> {
    anyhow::ensure!(
        api["tools"][0]["id"] == "spawn_agent",
        "missing installed spawn_agent: {api}"
    );
    api["tools"][0]["input"]["schema"]["oneOf"]
        .as_array()
        .map(Vec::as_slice)
        .context("spawn_agent profile branches")
}

fn refreshed_acp_entry(receipt: &serde_json::Value) -> Result<(&str, &str)> {
    let profile = &receipt["profile"];
    let account = &receipt["account"];
    assert_eq!(profile["workspaceMode"], "directory");
    let id = profile["definition"]["definitionId"]
        .as_str()
        .context("shared executor profile")?;
    assert_eq!(id, "executor");
    assert!(profile.get("binding").is_none());
    assert_eq!(
        account["profileIds"],
        serde_json::json!([id, "explorer", "worktree_executor"])
    );
    let model = account["models"]
        .as_array()
        .context("new ACP candidate models")?
        .iter()
        .find(|model| model["modelId"] == "gemini-helium")
        .context("new ACP model choice")?;
    assert_eq!(
        model["reasoningEfforts"],
        serde_json::json!(["shallow", "deep"])
    );
    Ok((
        id,
        account["accountId"]
            .as_str()
            .context("new ACP candidate identity")?,
    ))
}

#[tokio::test]
async fn installed_native_and_acp_root_tools_refresh_after_an_acp_account_is_added() -> Result<()> {
    use any_agent::{
        context::OpaquePayload,
        thread::{ToolOutcome, external::ExternalProgram},
    };
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    let fixture = Fixture::new("delegation-model").await?;
    let mut provider = pl_provider_fixture::FixtureServer::start(Vec::new()).await?;
    let scenario = async {
        change_delegation_defaults(&fixture)?;
        let model = discovery_fixture::configuration(&provider)?;
        let (owner, caller, _) = Box::pin(host_with_model(&fixture, true, Some(model))).await?;
        let native = owner
            .observed_thread(caller.thread_id.as_str())
            .context("original Native owner")?;
        // The first parallel dispatch can return before the child-membership
        // refresh. Inspect the installed generation before creating any child.
        let initial = discovery_fixture::Probe::queue(
            &mut provider,
            &[
                "spawn_agent",
                "interrupt_agent",
                "send_message",
                "close_agent",
            ],
        )
        .run(&native)
        .await?;
        assert!(initial.found("spawn_agent") && initial.found("interrupt_agent"));
        assert!(!initial.found("send_message") && !initial.found("close_agent"));
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        opened.completion.wait().await?;
        let acp_session = fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(opened.target.session_id.clone())?)
            .context("original ACP session")?;
        let resources = acp_session
            .resident_acp(&opened.target.thread_id)?
            .context("original ACP resources")?;
        let acp = resources
            .program_owner
            .get()
            .context("original ACP Program owner")?;
        let api_args = || json!({"ids":["spawn_agent"],"full":true});
        let discover_acp = || async {
            let output = acp
                .discover_external(serde_json::from_value(api_args())?)
                .await?;
            output.data().cloned().context("ACP installed API result")
        };
        let native_before = native_refresh_probe(&native, &mut provider, "api", api_args()).await?;
        let acp_before = discover_acp().await?;
        // ACP replaces tool handles via register_tools, not install_runtime_bundle.
        // The schema stays stable, so confirm the next publication by actually
        // querying its account groups below.
        let acp_revision = acp.snapshot().observation_revision;
        let mut acp_updates = acp.subscribe();
        let mut native_updates = native.subscribe();
        let mut native_revision = native.snapshot().runtime_bundle.revision;

        // The only post-open configuration change is an ACP definition. No
        // saved Profile, turn setting, or explicit tool reinstall wakes either root.
        let config = &fixture.runtime.config_runtime;
        let profile_revision = config.agent_profiles_snapshot()?.revision;
        let definitions = config.read_acp_definitions();
        let mut added = definitions.definitions["business-peer"].definition.clone();
        added.id = REFRESH_ACP_ACCOUNT.into();
        added.display_name = "Catalog-added fixture peer".into();
        config.save_acp_definition(&added, None)?;
        assert_eq!(
            config.agent_profiles_snapshot()?.revision,
            profile_revision,
            "an unrelated saved Profile publication could hide a missing ACP subscription"
        );

        let acp_after = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(snapshot) = acp_updates.next().await {
                if snapshot.observation_revision > acp_revision {
                    return discover_acp().await;
                }
            }
            anyhow::bail!("ACP root closed before installing the new account")
        })
        .await
        .context("ACP account definition did not refresh the installed Program catalog")??;
        let cancellation = CancellationToken::new();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let acp_inventory: Value = tokio::time::timeout(Duration::from_secs(10), async {
            let receipt = acp
                .submit_external(
                    ExternalProgram {
                        input: OpaquePayload::text(REFRESH_ACP_QUERY),
                        client_request_id: None,
                        prompt_id: None,
                    },
                    cancellation.clone(),
                )
                .await?;
            let delivery = acp.wait_task(&receipt.id, cancellation.clone()).await?;
            anyhow::ensure!(
                matches!(delivery.outcome, ToolOutcome::Succeeded),
                "{:?}",
                delivery.outcome
            );
            let output = delivery
                .output
                .data()
                .and_then(|data| data["output"].as_str())
                .context("ACP inventory Program output")?;
            Ok::<_, anyhow::Error>(serde_json::from_str(output)?)
        })
        .await??;
        let (profile_id, _) = refreshed_acp_entry(&acp_inventory)?;
        let branch = |api: &Value| -> Result<Option<Value>> {
            Ok(spawn_branches(api)?
                .iter()
                .find(|branch| branch["properties"]["profileId"]["const"] == profile_id)
                .cloned())
        };
        assert_eq!(
            spawn_branches(&acp_before)?.len(),
            spawn_branches(&acp_after)?.len()
        );
        assert!(branch(&acp_before)?.is_some());
        assert!(branch(&native_before)?.is_some());
        let acp_branch = branch(&acp_after)?
            .context("the installed ACP spawn declaration must retain the shared executor")?;
        assert!(
            acp_branch["required"]
                .as_array()
                .context("required ACP spawn fields")?
                .contains(&json!("modelSelection"))
        );

        let native_branch = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(snapshot) = native_updates.next().await {
                if snapshot.runtime_bundle.revision <= native_revision {
                    continue;
                }
                native_revision = snapshot.runtime_bundle.revision;
                let api = native_refresh_probe(&native, &mut provider, "api", api_args()).await?;
                if let Some(branch) = branch(&api)? {
                    return Ok(branch);
                }
            }
            anyhow::bail!("Native root closed before installing the new account")
        })
        .await
        .context("ACP account definition did not refresh the installed Native tools")??;
        assert!(
            native_branch["required"]
                .as_array()
                .context("required Native spawn fields")?
                .contains(&json!("modelSelection"))
        );
        let native_inventory = native_refresh_probe(
            &native,
            &mut provider,
            "run_code",
            json!({"input":REFRESH_ACP_QUERY}),
        )
        .await?;
        assert_eq!(
            refreshed_acp_entry(&native_inventory)?,
            refreshed_acp_entry(&acp_inventory)?
        );

        assert!(
            owner
                .observed_thread(caller.thread_id.as_str())
                .is_some_and(|current| native.same_instance(&current))
        );
        assert!(
            acp_session
                .resident_acp(&opened.target.thread_id)?
                .is_some_and(|current| Arc::ptr_eq(&resources, &current))
        );
        assert!(
            peer_prompt_sessions(&fixture)?.is_empty(),
            "candidate discovery must not send an ACP generation request"
        );
        Ok(())
    };
    let result = std::panic::AssertUnwindSafe(Box::pin(scenario))
        .catch_unwind()
        .await;
    let closed = close_fixture(&fixture, result).await;
    let requests = provider.finish().await;
    closed?;
    requests?;
    Ok(())
}

async fn peer_host_mcp_mixed_reports(mode: &str, source: crate::HostMcpSource) -> Result<()> {
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step};
    use serde_json::{Value, json};

    let fixture = Fixture::with_mcp_source(mode, source).await?;
    let provider = FixtureServer::start(vec![Step::prompt(
        Protocol::Chat,
        "collaboration-native-child",
        0,
        Reply::Sse(vec![
            json!({
                "id":"native-fixture","model":"mixed-native-model",
                "choices":[{"index":0,"delta":{"role":"assistant","content":"Native fixture answer"},"finish_reason":null}],
            }),
            json!({
                "id":"native-fixture","model":"mixed-native-model",
                "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16},
            }),
        ]),
    )])
    .await?;
    let result = std::panic::AssertUnwindSafe(async {
        save_profile(&fixture)?;
        save_host_mcp_native_profile(&fixture, provider.base_url())?;
        let mut opening = fixture.open().await?;
        Fixture::ready(&mut opening).await?;
        opening.completion.wait().await?;
        let target = opening.target;
        let owner = fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("ACP root owner")?;
        let caller = owner.acp_identity(&target.thread_id).context("ACP root")?;
        let root = owner
            .resident_acp(&target.thread_id)?
            .context("ACP root resources")?;
        let profiles = fixture.runtime.config_runtime.agent_profiles_snapshot()?;
        let selection = fixture.runtime.config_runtime.read()?.config.delegation;
        let host = owner.acp_agent_host(&caller, &root, &profiles, selection)?;

        let run = fixture
            .runtime
            .acp()
            .prompt_session(
                target.clone(),
                vec![crate::acp_schema::ContentBlock::Text(
                    crate::acp_schema::TextContent::new("collaboration-acp-root"),
                )],
            )
            .await?;
        let parent_done = completion(&root, 0).await?;
        assert_eq!(parent_done.run.sequence, run.sequence);
        assert!(parent_done.result.is_ok(), "{:?}", parent_done.result);
        assert_eq!(parent_done.summary, "collaboration complete");
        let reports: Vec<Value> = serde_json::from_slice(&std::fs::read(
            fixture.home.path().join("collaboration-closed-loop.json"),
        )?)?;
        assert_eq!(reports.len(), 2);
        let sessions = fixture.runtime.store.product().catalog().sessions();
        let mut sessions = sessions
            .iter()
            .filter(|s| s.workspace_id == fixture.workspace.id);
        let session = sessions.next().context("published root Session")?;
        assert_eq!(session.session_id, caller.session_id.as_str());
        assert_eq!(session.root_agent_id, caller.agent_id.as_str());
        assert!(
            sessions.next().is_none(),
            "child published a second Session"
        );
        assert_eq!(
            host.list(call(&host, &caller, "list-mixed")).await?.len(),
            3
        );
        let sessions = fixture.business_sessions()?;
        assert_eq!(
            sessions
                .iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["remote-one", "remote-2"]
        );
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("collaboration-child-denied"))?,
            "remote-2"
        );
        let prompts = peer_prompt_sessions(&fixture)?;
        assert_eq!(prompts, ["remote-one", "remote-2"]);
        assert_eq!(
            std::fs::read_to_string(fixture.home.path().join("spawns"))?
                .lines()
                .count(),
            1,
            "same-account ACP parent and child must share the original peer"
        );

        for report in reports {
            assert_eq!(report["businessReportCount"], 1);
            let agent = crate::AgentId::new(report["agentId"].as_str().context("agentId")?)?;
            let identity = fixture
                .runtime
                .workspaces
                .directory_state
                .member_identity(&caller.session_id, &agent)
                .context("published child identity")?;
            assert_eq!(identity.parent_agent_id.as_ref(), Some(&caller.agent_id));
            let child_id = identity.thread_id.as_str();
            if report["backend"] == "acp" {
                let child = owner
                    .resident_acp(child_id)?
                    .context("ACP child resources")?;
                let done = completion(&child, 0).await?;
                assert!(done.result.is_ok(), "{:?}", done.result);
                assert_eq!(
                    report["runRef"],
                    crate::session::run_ref::acp(
                        &child.generation,
                        done.run.instance,
                        done.run.sequence
                    )
                );
                wait_for_acknowledged_report(&child, done.completion_sequence).await?;
            } else {
                assert_eq!(report["backend"], "native");
                assert!(owner.observed_thread(child_id).is_some());
            }
            assert!(owner.child_wake_bindings(child_id).is_empty());
            let closed = host
                .close(
                    call(&host, &caller, &format!("close-{agent}")),
                    agent.as_str(),
                    pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
                )
                .await?;
            assert!(closed.error.is_none(), "{closed:?}");
            assert!(closed.agents[0].execution_closed);
            if report["backend"] == "acp" {
                assert!(owner.resident_acp(child_id)?.is_none());
            }
            assert!(owner.observed_thread(child_id).is_none());
            assert!(owner.child_wake_bindings(child_id).is_empty());
        }
        if mode == "collaboration-stdio" {
            let joined = std::fs::read_to_string(fixture.home.path().join("stdio-joined.jsonl"))?;
            let mut joined = joined
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            joined.sort_by(|a, b| a["sessionId"].as_str().cmp(&b["sessionId"].as_str()));
            assert_eq!(joined.len(), 2);
            assert_eq!(joined[0]["sessionId"], "remote-2");
            assert_eq!(joined[1]["sessionId"], "remote-one");
            assert_ne!(joined[0]["pid"], joined[1]["pid"]);
        }
        assert!(
            fixture
                .runtime
                .acp()
                .close_session(target)
                .await?
                .local_complete
        );
        assert!(root.cancellation.is_cancelled());
        Ok(())
    })
    .catch_unwind()
    .await;
    let closed = close_fixture(&fixture, result).await;
    let requests = provider.finish().await;
    closed?;
    assert_eq!(
        requests?.len(),
        1,
        "Native child must be prompted exactly once"
    );
    Ok(())
}

fn peer_prompt_sessions(fixture: &Fixture) -> Result<Vec<String>> {
    let path = fixture.home.path().join("business-prompt-sessions.jsonl");
    match std::fs::read_to_string(path) {
        Ok(rows) => Ok(rows
            .lines()
            .map(serde_json::from_str)
            .collect::<std::result::Result<_, _>>()?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

const PRIVATE_PROBE_CALLS: &str = "session/new\nsession/close\n";

fn peer_probe_calls(fixture: &Fixture) -> Result<String> {
    match std::fs::read_to_string(fixture.home.path().join("probe-calls")) {
        Ok(calls) => Ok(calls),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

fn acp_target(
    identity: &crate::AgentThreadIdentity,
    resources: &super::AcpResources,
) -> crate::AcpSessionTarget {
    crate::AcpSessionTarget {
        session_id: identity.session_id.to_string(),
        agent_id: identity.agent_id.to_string(),
        thread_id: identity.thread_id.to_string(),
        instance: resources.instance,
    }
}

fn acp_spawn_request(profile: &str, options: serde_json::Value) -> Result<AgentSpawn> {
    Ok(serde_json::from_value(serde_json::json!({
        "profileId": profile,
        "taskSummary": "Verify ACP child publication",
        "message": "first child task",
        "sessionOptions": options,
    }))?)
}

fn host_mcp_native_spawn_request(message: &str) -> Result<AgentSpawn> {
    Ok(serde_json::from_value(serde_json::json!({
        "profileId": "host-mcp-native",
        "taskSummary": "Verify Native child publication",
        "message": message,
    }))?)
}

#[tokio::test]
async fn automatic_delegation_catalog_and_spawn_share_account_identity_and_live_model_options()
-> Result<()> {
    use pl_model::config::{AccountConfig, AccountId};
    use pl_model::model::CatalogModel;
    use serde_json::json;

    let fixture = Fixture::new("delegation-model").await?;
    let scenario = std::panic::AssertUnwindSafe(async {
        // The root opens business-peer and may prime its configuration. A
        // different child account stays cold until the candidate inventory.
        let definitions = fixture.runtime.config_runtime.read_acp_definitions();
        let mut delegate = definitions.definitions["business-peer"].definition.clone();
        delegate.id = "delegate-peer".into();
        delegate.display_name = "Delegate peer".into();
        fixture
            .runtime
            .config_runtime
            .save_acp_definition(&delegate, None)?;
        save_acp_profile(
            &fixture,
            "acp-child",
            "delegate-peer",
            crate::AgentWorkspaceMode::Directory,
        )?;
        save_acp_profile(
            &fixture,
            "same-account-role",
            "delegate-peer",
            crate::AgentWorkspaceMode::Unrestricted,
        )?;
        change_delegation_defaults(&fixture)?;
        let current = fixture.runtime.config_runtime.read()?;
        fixture
            .runtime
            .config_runtime
            .update(current.revision, |config| {
                let mut config = config.clone();
                for (id, name) in [
                    ("delegate-peer", "Native delegate fixture"),
                    ("acp:delegate-peer", "ACP native delegate fixture"),
                ] {
                    let mut account = AccountConfig::from_explicit_models(
                        pl_model::protocol::providers::openai::compatible_endpoint(
                            "Native compatibility fixture",
                            "http://127.0.0.1:9",
                        ),
                        vec![CatalogModel::compatible("gemini-helium")],
                    );
                    account.name = name.into();
                    config.models.accounts.insert(AccountId::new(id)?, account);
                }
                Ok(config)
            })?;

        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let startup_probes = peer_probe_calls(&fixture)?;
        let _management = fixture
            .runtime
            .delegation()
            .list_models(Default::default())
            .await?;
        assert_eq!(
            peer_probe_calls(&fixture)?,
            startup_probes,
            "management inventory must not start an ACP probe"
        );
        // Both accounts now have execution entries. Make only the root account
        // warm before comparing full inventory against the probe log.
        let root_candidates = host
            .list_delegation_models(
                call(&host, &caller, "warm-root-account"),
                crate::ListDelegationModelsRequest {
                    account_id: Some("acp:business-peer".into()),
                    ..Default::default()
                },
            )
            .await?;
        assert_eq!(root_candidates.accounts.len(), 1);
        let root_probes = peer_probe_calls(&fixture)?;
        let excluded = host
            .list_delegation_models(
                call(&host, &caller, "filter-cold-account"),
                crate::ListDelegationModelsRequest {
                    account_id: Some("acp:delegate-peer".into()),
                    min_context_window: Some(1),
                    ..Default::default()
                },
            )
            .await?;
        assert!(excluded.accounts.is_empty());
        assert_eq!(
            peer_probe_calls(&fixture)?,
            root_probes,
            "ordinary filtering must skip even a cold account"
        );
        let listed = host
            .list_delegation_models(call(&host, &caller, "model-list"), Default::default())
            .await?;
        let warmed_probes = format!("{root_probes}{PRIVATE_PROBE_CALLS}");
        assert_eq!(
            peer_probe_calls(&fixture)?,
            warmed_probes,
            "the first selector lookup should probe only the cold child account"
        );
        let group = |account: &str| -> Result<&crate::DelegationAccountCandidates> {
            listed
                .accounts
                .iter()
                .find(|group| group.account_id == account)
                .with_context(|| format!("missing candidate account {account}"))
        };
        let acp = group("acp:delegate-peer")?;
        assert_eq!(
            acp.profile_ids,
            [
                "acp-child",
                "executor",
                "explorer",
                "same-account-role",
                "worktree_executor"
            ]
        );
        let profiles = host
            .list_agent_profiles(call(&host, &caller, "account-roles"))
            .await?;
        let profiles = profiles["profiles"]
            .as_array()
            .context("list_agent_profiles profiles array")?;
        assert!(profiles.iter().any(|profile| {
            profile["definition"]["definitionId"] == "executor"
                && profile["workspaceMode"] == "directory"
                && profile.get("binding").is_none()
        }));
        assert_eq!(acp.billing_kind, crate::BillingKind::Unknown);
        let model = acp
            .models
            .iter()
            .find(|value| value.model_id == "gemini-helium")
            .context("peer's declared model choice")?;
        assert_eq!(model.reasoning_efforts, ["shallow", "deep"]);
        assert!(
            model.reference_usd_per_mtok.is_none(),
            "an identically named generic model has no agy quote"
        );
        assert!(
            group("delegate-peer")?
                .profile_ids
                .iter()
                .all(|profile| profile != "acp-child")
        );
        assert!(
            group("native:acp:delegate-peer")?
                .models
                .iter()
                .any(|model| model.model_id == "gemini-helium")
        );

        let details = |accounts: &[&str]| crate::GetDelegationModelsRequest {
            models: accounts
                .iter()
                .map(|account| crate::GetDelegationModelRequest {
                    account_id: (*account).into(),
                    model_id: "gemini-helium".into(),
                })
                .collect(),
            evaluation_page: None,
        };
        let batch = host
            .get_delegation_models(
                call(&host, &caller, "model-details"),
                details(&[
                    "native:acp:delegate-peer",
                    "acp:delegate-peer",
                    "delegate-peer",
                ]),
            )
            .await?;
        assert_eq!(batch.results.len(), 3);
        for (entry, expected) in batch.results.iter().zip([
            ("native:acp:delegate-peer", false),
            ("acp:delegate-peer", true),
            ("delegate-peer", false),
        ]) {
            let crate::DelegationModelResult::Found { detail, .. } = entry else {
                anyhow::bail!("mixed detail must preserve both namespaces: {entry:?}")
            };
            assert_eq!(detail.account_id, expected.0);
            assert_eq!(detail.descriptor.transport.protocol == "acp", expected.1);
            if expected.1 {
                assert_eq!(
                    detail.descriptor.reasoning.as_ref().unwrap().parameter,
                    "depth-choice"
                );
                assert_eq!(detail.performance.sample_count, 0);
                assert!(detail.official_usd_price.is_none());
            }
        }
        assert_eq!(
            peer_probe_calls(&fixture)?,
            warmed_probes,
            "mixed details should reuse the warm model observation"
        );

        let mut acp_only = host.clone();
        acp_only
            .catalog
            .profiles
            .retain(|profile| matches!(profile.binding, crate::AgentBinding::Acp(_)));
        let tools =
            crate::studio::runtime::acp_host_mcp::program_catalog(Arc::new(acp_only.clone()), None)
                .await?;
        for tool in ["list_delegation_models", "get_delegation_models"] {
            assert!(
                tools
                    .iter()
                    .any(|registration| registration.tool_id() == tool),
                "{tool}"
            );
        }
        assert!(
            !tools
                .iter()
                .any(|registration| registration.tool_id() == "agent_once")
        );
        let acp_only_candidates = acp_only
            .list_delegation_models(
                call(&acp_only, &caller, "acp-only-list"),
                Default::default(),
            )
            .await?;
        assert_eq!(acp_only_candidates.accounts.len(), 1);
        assert_eq!(
            acp_only_candidates
                .accounts
                .iter()
                .map(|group| group.account_id.as_str())
                .collect::<std::collections::BTreeSet<_>>(),
            [acp.account_id.as_str()].into_iter().collect(),
            "without shared roles only the account with explicit allowed profiles remains"
        );
        let blocked = acp_only
            .get_delegation_models(
                call(&acp_only, &caller, "acp-only-detail"),
                details(&["delegate-peer"]),
            )
            .await?;
        assert!(matches!(
            blocked.results.as_slice(),
            [crate::DelegationModelResult::Error { .. }]
        ));

        let request =
            |account: &str, model: &str, effort: &str, raw_config: bool| -> Result<AgentSpawn> {
                let mut input = json!({
                    "profileId": "acp-child",
                    "taskSummary": "Select the existing peer model",
                    "message": "test automatic configuration",
                    "modelSelection": {"accountId":account,"modelId":model,"effort":effort},
                });
                if raw_config {
                    input["sessionOptions"] = json!([]);
                }
                Ok(serde_json::from_value(input)?)
            };
        for (case, account_id, model_id, effort, raw) in [
            (
                "wrong-account",
                "delegate-peer",
                "gemini-helium",
                "deep",
                false,
            ),
            (
                "wrong-external-account",
                "acp:business-peer",
                "gemini-helium",
                "deep",
                false,
            ),
            (
                "undeclared-model",
                "acp:delegate-peer",
                "unseen",
                "deep",
                false,
            ),
            (
                "undeclared-effort",
                "acp:delegate-peer",
                "gemini-helium",
                "extreme",
                false,
            ),
            (
                "mixed-inputs",
                "acp:delegate-peer",
                "gemini-helium",
                "deep",
                true,
            ),
        ] {
            assert!(
                Box::pin(host.spawn(
                    call(&host, &caller, case),
                    request(account_id, model_id, effort, raw)?
                ))
                .await
                .is_err(),
                "{case}"
            );
        }
        assert!(!fixture.home.path().join("business-prompts.jsonl").exists());
        assert!(
            !fixture
                .home
                .path()
                .join("delegation-configs.jsonl")
                .exists(),
            "invalid input must not reach set_config"
        );
        assert_eq!(
            peer_probe_calls(&fixture)?,
            warmed_probes,
            "wrong inputs must not expire the probe"
        );

        let spawned = Box::pin(host.spawn(
            call(&host, &caller, "accepted-selection"),
            request(&acp.account_id, &model.model_id, "deep", false)?,
        ))
        .await?;
        assert!(
            spawned.receipt.message_accepted && spawned.receipt.run_ref.is_some(),
            "{spawned:?}"
        );
        let child = published_spawn_identity(&fixture, &caller, &spawned)?;
        let resources = owner
            .resident_acp(child.thread_id.as_str())?
            .context("accepted child")?;
        completion(&resources, 0).await?;
        let calls = std::fs::read_to_string(fixture.home.path().join("delegation-configs.jsonl"))?;
        let applied = calls
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(applied.len(), 2);
        assert_eq!(applied[0][1], "engine-choice");
        assert_eq!(applied[0][2], "gemini-helium");
        assert_eq!(applied[1][1], "depth-choice");
        assert_eq!(applied[1][2], "deep");
        let paths = fixture.runtime.store.product().paths();
        let desired = super::saved_config::load(paths, child.thread_id.as_str())?
            .context("verified automatic selection is durable")?;
        assert_eq!(desired.selections.len(), 2);
        assert_eq!(desired.selections[0].id.to_string(), "engine-choice");
        assert_eq!(desired.selections[1].id.to_string(), "depth-choice");
        assert_eq!(
            peer_probe_calls(&fixture)?,
            warmed_probes,
            "successful dispatch should also reuse the warm observation"
        );

        // The probe's cached value is still known, but this real session no
        // longer accepts it after setting the model. Do not prompt or retry.
        std::fs::write(fixture.home.path().join("mode"), "delegation-model-drift")?;
        let failed = Box::pin(host.spawn(
            call(&host, &caller, "outdated-selection"),
            request(&acp.account_id, &model.model_id, "deep", false)?,
        ))
        .await?;
        assert!(!failed.receipt.message_accepted && failed.receipt.run_ref.is_none());
        assert!(failed.message_error.is_some());
        let failed_id = published_spawn_identity(&fixture, &caller, &failed)?;
        assert_ne!(failed_id.agent_id, child.agent_id);
        assert!(super::saved_config::load(paths, failed_id.thread_id.as_str())?.is_none());
        let prompts = std::fs::read_to_string(fixture.home.path().join("business-prompts.jsonl"))?;
        assert_eq!(prompts.lines().count(), 1);
        assert_eq!(
            peer_probe_calls(&fixture)?,
            warmed_probes,
            "failed delivery does not itself retry"
        );
        let refreshed = host
            .list_delegation_models(
                call(&host, &caller, "read-after-drift"),
                crate::ListDelegationModelsRequest {
                    account_id: Some(acp.account_id.clone()),
                    ..Default::default()
                },
            )
            .await?;
        assert_eq!(refreshed.accounts.len(), 1);
        assert_eq!(
            peer_probe_calls(&fixture)?,
            format!("{warmed_probes}{PRIVATE_PROBE_CALLS}"),
            "live drift expires the chosen observation"
        );

        let accounts = fixture.runtime.config_runtime.read_acp_definitions();
        let previous = &accounts.definitions["delegate-peer"];
        let mut disabled = previous.definition.clone();
        disabled.enabled = false;
        fixture
            .runtime
            .config_runtime
            .save_acp_definition(&disabled, Some(previous.document_revision))?;
        let mixed = host
            .get_delegation_models(
                call(&host, &caller, "details-after-disable"),
                details(&["acp:delegate-peer", "delegate-peer"]),
            )
            .await?;
        assert!(matches!(
            mixed.results.as_slice(),
            [crate::DelegationModelResult::Error { account_id: disabled_id, .. },
             crate::DelegationModelResult::Found { account_id: native_id, .. }]
                if disabled_id == &acp.account_id && native_id == "delegate-peer"
        ));
        assert!(
            Box::pin(host.spawn(
                call(&host, &caller, "stale-executor-account"),
                AgentSpawn {
                    profile_id: "executor".into(),
                    ..request(&acp.account_id, &model.model_id, "deep", false)?
                },
            ))
            .await
            .is_err(),
            "a shared executor must reject a disabled account"
        );
        assert_eq!(peer_prompt_sessions(&fixture)?.len(), 1);
        Ok(())
    })
    .catch_unwind()
    .await;
    close_fixture(&fixture, scenario).await
}

#[tokio::test]
async fn automatic_acp_rejects_effort_newly_declared_after_model_switch() -> Result<()> {
    let fixture = Fixture::new("delegation-model-new-effort").await?;
    let scenario = std::panic::AssertUnwindSafe(async {
        save_profile(&fixture)?;
        change_delegation_defaults(&fixture)?;
        let (_, caller, host) = Box::pin(host(&fixture, false)).await?;
        let filter = crate::ListDelegationModelsRequest {
            account_id: Some("acp:business-peer".into()),
            ..Default::default()
        };
        let list = host
            .list_delegation_models(call(&host, &caller, "discover-no-effort"), filter.clone())
            .await?;
        let [account] = list.accounts.as_slice() else {
            anyhow::bail!("expected the bound ACP account");
        };
        let choice = account
            .models
            .iter()
            .find(|value| value.model_id == "gemini-helium")
            .context("probe should declare the model without effort")?;
        assert!(choice.reasoning_efforts.is_empty());
        let request = || -> Result<AgentSpawn> {
            Ok(serde_json::from_value(serde_json::json!({
                "profileId": "acp-child",
                "taskSummary": "Verify live effort declaration",
                "message": "Start only with verified configuration",
                "modelSelection": {"accountId": account.account_id, "modelId": choice.model_id},
            }))?)
        };
        let log = fixture.home.path().join("probe-calls");
        let initial_probe = std::fs::read_to_string(&log)?;
        assert_eq!(
            initial_probe.lines().collect::<Vec<_>>(),
            ["session/new", "session/close"]
        );
        let failed = Box::pin(host.spawn(call(&host, &caller, "new-effort"), request()?)).await?;
        assert!(!failed.receipt.message_accepted && failed.receipt.run_ref.is_none());
        let error = failed
            .message_error
            .as_ref()
            .context("mismatched effort must block first prompt")?;
        assert!(
            error.to_string().contains("effort declaration changed"),
            "{error:#}"
        );
        let child = published_spawn_identity(&fixture, &caller, &failed)?;
        let paths = fixture.runtime.store.product().paths();
        assert!(super::saved_config::load(paths, child.thread_id.as_str())?.is_none());
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        let set_options =
            std::fs::read_to_string(fixture.home.path().join("delegation-configs.jsonl"))?;
        let mut set_options = set_options.lines();
        let model_set: serde_json::Value = serde_json::from_str(
            set_options
                .next()
                .context("model set must reach the peer")?,
        )?;
        assert!(set_options.next().is_none(), "no implicit effort set");
        assert_eq!(model_set[1], "engine-choice");
        assert_eq!(model_set[2], "gemini-helium");
        assert_eq!(std::fs::read_to_string(&log)?, initial_probe);

        std::fs::write(
            fixture.home.path().join("mode"),
            "delegation-model-no-effort",
        )?;
        let refreshed = host
            .list_delegation_models(call(&host, &caller, "rediscover-no-effort"), filter)
            .await?;
        assert_eq!(refreshed.accounts.len(), 1);
        assert_eq!(
            std::fs::read_to_string(&log)?,
            initial_probe.repeat(2),
            "the mismatch must age out the observation"
        );
        let accepted =
            Box::pin(host.spawn(call(&host, &caller, "really-no-effort"), request()?)).await?;
        assert!(
            accepted.receipt.message_accepted && accepted.receipt.run_ref.is_some(),
            "{accepted:?}"
        );
        let child = published_spawn_identity(&fixture, &caller, &accepted)?;
        let desired = super::saved_config::load(paths, child.thread_id.as_str())?
            .context("model-only DesiredConfig")?;
        assert_eq!(desired.selections.len(), 1);
        assert_eq!(desired.selections[0].id.to_string(), "engine-choice");
        Ok(())
    })
    .catch_unwind()
    .await;
    close_fixture(&fixture, scenario).await
}

#[tokio::test]
async fn explicit_acp_model_refresh_probes_the_named_account_before_applying_filters() -> Result<()>
{
    let fixture = Fixture::new("delegation-model").await?;
    let scenario = std::panic::AssertUnwindSafe(async {
        save_profile(&fixture)?;
        change_delegation_defaults(&fixture)?;
        let (_, caller, host) = Box::pin(host(&fixture, false)).await?;
        // The peer logs session/close before the startup probe publishes its
        // generation. A refresh can join that probe until the result is visible.
        let initial = host
            .list_delegation_models(
                call(&host, &caller, "await-initial-models"),
                crate::ListDelegationModelsRequest {
                    account_id: Some("acp:business-peer".into()),
                    ..Default::default()
                },
            )
            .await?;
        assert_eq!(initial.accounts.len(), 1);
        let mut expected_calls = peer_probe_calls(&fixture)?;
        let filters = [
            crate::ListDelegationModelsRequest {
                min_context_window: Some(1),
                ..Default::default()
            },
            crate::ListDelegationModelsRequest {
                billing_kind: Some(crate::BillingKind::Metered),
                ..Default::default()
            },
            crate::ListDelegationModelsRequest {
                capabilities: vec![crate::DelegationModelCapability::ToolCalling],
                ..Default::default()
            },
        ];
        for (index, mut filter) in filters.into_iter().enumerate() {
            filter.account_id = Some("acp:business-peer".into());
            let skipped = host
                .list_delegation_models(
                    call(&host, &caller, &format!("ordinary-filter-{index}")),
                    filter.clone(),
                )
                .await?;
            assert!(skipped.accounts.is_empty(), "filter {index}");
            assert_eq!(
                peer_probe_calls(&fixture)?,
                expected_calls,
                "ordinary read must not probe for filter {index}"
            );
            filter.refresh = true;
            let refreshed = host
                .list_delegation_models(
                    call(&host, &caller, &format!("refreshed-filter-{index}")),
                    filter,
                )
                .await?;
            assert!(
                refreshed.accounts.is_empty(),
                "probe results still obey filter {index}"
            );
            expected_calls.push_str(PRIVATE_PROBE_CALLS);
            assert_eq!(
                peer_probe_calls(&fixture)?,
                expected_calls,
                "explicit refresh must run exactly one probe for filter {index}",
            );
        }
        let unfiltered = host
            .list_delegation_models(
                call(&host, &caller, "unfiltered-after-refresh"),
                crate::ListDelegationModelsRequest {
                    account_id: Some("acp:business-peer".into()),
                    ..Default::default()
                },
            )
            .await?;
        let [account] = unfiltered.accounts.as_slice() else {
            anyhow::bail!("the refreshed account must remain visible without hard filters");
        };
        assert_eq!(account.account_id, "acp:business-peer");
        assert_eq!(account.billing_kind, crate::BillingKind::Unknown);
        let model = account
            .models
            .iter()
            .find(|model| model.model_id == "gemini-helium")
            .context("the refreshed model must be visible in the warm inventory")?;
        assert!(
            model.official_usd_per_mtok.is_none() && model.reference_usd_per_mtok.is_none(),
            "a generic peer must not gain agy reference prices for a matching model name"
        );
        assert_eq!(peer_probe_calls(&fixture)?, expected_calls);
        Ok(())
    })
    .catch_unwind()
    .await;
    close_fixture(&fixture, scenario).await
}

#[tokio::test]
async fn automatic_acp_without_a_model_option_accepts_the_service_default() -> Result<()> {
    let fixture = Fixture::new("probe-empty").await?;
    let scenario = std::panic::AssertUnwindSafe(async {
        save_profile(&fixture)?;
        change_delegation_defaults(&fixture)?;
        let (_, caller, host) = Box::pin(host(&fixture, false)).await?;
        let account = host
            .list_delegation_models(
                call(&host, &caller, "no-model-option"),
                crate::ListDelegationModelsRequest {
                    account_id: Some("acp:business-peer".into()),
                    ..Default::default()
                },
            )
            .await?;
        assert!(account.accounts.is_empty());
        let request = |profile_id: &str| -> Result<AgentSpawn> {
            Ok(serde_json::from_value(serde_json::json!({
                "profileId":profile_id, "taskSummary":"Use the service default", "message":"Default child task",
            }))?)
        };
        let rejected = Box::pin(host.spawn(
            call(&host, &caller, "executor-without-model"),
            request("executor")?,
        )).await;
        assert!(rejected.is_err(), "executor requires an explicit selection");
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        let spawned = Box::pin(host.spawn(call(&host, &caller, "default-acp-child"), request("acp-child")?)).await?;
        assert!(spawned.receipt.message_accepted && spawned.receipt.run_ref.is_some(), "{spawned:?}");
        Ok(())
    })
    .catch_unwind()
    .await;
    close_fixture(&fixture, scenario).await
}

fn published_spawn_identity(
    fixture: &Fixture,
    caller: &crate::AgentThreadIdentity,
    result: &pl_tool::collaboration::control::AgentSpawnResult,
) -> Result<crate::AgentThreadIdentity> {
    let agent_id = crate::AgentId::new(result.receipt.agent_id.clone())?;
    let identity = fixture
        .runtime
        .workspaces
        .directory_state
        .member_identity(&caller.session_id, &agent_id)
        .context("spawn must remain published to the directory")?;
    assert_eq!(identity.parent_agent_id.as_ref(), Some(&caller.agent_id));
    Ok(identity)
}

async fn configure_parent_format(
    fixture: &Fixture,
    owner: &SessionRuntime,
    caller: &crate::AgentThreadIdentity,
) -> Result<()> {
    let resources = owner
        .resident_acp(caller.thread_id.as_str())?
        .context("ACP parent")?;
    fixture
        .runtime
        .acp()
        .configure_session(
            acp_target(caller, &resources),
            "format".into(),
            crate::acp_schema::SessionConfigOptionValue::ValueId {
                value: "json".into(),
            },
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn invalid_acp_config_keeps_child_published_without_prompt_or_desired_config() -> Result<()> {
    use serde_json::json;

    let fixture = Fixture::new("child-config").await?;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        configure_parent_format(&fixture, &owner, &caller).await?;
        let model_override = serde_json::from_value(json!({
            "profileId":"acp-child", "taskSummary":"Disallowed fixed-mode override",
            "message":"Do not submit", "modelSelection":{"accountId":"acp:business-peer","modelId":"any"}
        }))?;
        assert!(
            Box::pin(host.spawn(call(&host, &caller, "fixed-model-override"), model_override))
                .await
                .is_err()
        );
        for (case, mode, options, error_text) in [
            (
                "unknown-id",
                "child-config",
                json!([{"id":"unknown","value":"plain"}]),
                None,
            ),
            (
                "unknown-value",
                "child-config",
                json!([{"id":"format","value":"xml"}]),
                None,
            ),
            (
                "different-readback",
                "child-config-mismatch",
                json!([{"id":"format","value":"plain"}]),
                Some("readback differs"),
            ),
            (
                "overwritten-option",
                "child-config-overwrite",
                json!([{"id":"format","value":"plain"},{"id":"explain","value":true}]),
                Some("later ACP child options changed"),
            ),
        ] {
            std::fs::write(fixture.home.path().join("mode"), mode)?;
            let spawned = host
                .spawn(
                    call(&host, &caller, case),
                    acp_spawn_request("acp-child", options)?,
                )
                .await?;
            assert_eq!(
                spawned.receipt.backend,
                crate::AgentBackendKind::Acp,
                "{case}"
            );
            assert!(!spawned.receipt.message_accepted, "{case}");
            assert!(spawned.receipt.run_ref.is_none(), "{case}");
            let error = spawned
                .message_error
                .as_ref()
                .context("configuration failure")?;
            if let Some(expected) = error_text {
                assert!(error.to_string().contains(expected), "{case}: {error:#}");
            }
            let child = published_spawn_identity(&fixture, &caller, &spawned)?;
            let id = child.thread_id.as_str();
            let resources = owner.resident_acp(id)?.context("published ACP child")?;
            let snapshot = resources.session()?.snapshot().await?;
            assert!(snapshot.active_run.is_none() && snapshot.last_completed.is_none());
            assert!(
                super::saved_config::load(fixture.runtime.store.product().paths(), id)?.is_none(),
                "{case} persisted unconfirmed DesiredConfig"
            );
            assert!(owner.child_wake_bindings(id).is_empty(), "{case}");
            assert_eq!(owner.0.state().session.unpublished_children().count(), 0);
            let closed = fixture
                .runtime
                .acp()
                .close_session(acp_target(&child, &resources))
                .await?;
            assert!(
                closed.local_complete && closed.owner_failures.is_empty(),
                "{closed:?}"
            );
            assert!(resources.cancellation.is_cancelled() && owner.resident_acp(id)?.is_none());
        }
        assert_eq!(fixture.business_sessions()?.len(), 5);
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        let desired = super::saved_config::load(
            fixture.runtime.store.product().paths(),
            caller.thread_id.as_str(),
        )?
        .context("parent DesiredConfig")?;
        assert_eq!(desired.selections.len(), 1);
        assert_eq!(
            desired.selections[0].value,
            crate::acp_schema::SessionConfigOptionValue::ValueId {
                value: "json".into()
            }
        );
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn missing_spawn_profile_and_removed_acp_account_do_not_reserve_children() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let scenario = async {
        let config = &fixture.runtime.config_runtime;
        let accounts = config.read_acp_definitions();
        let mut independent = accounts.definitions["business-peer"].definition.clone();
        independent.id = "soon-removed".into();
        independent.display_name = "Soon removed peer".into();
        config.save_acp_definition(&independent, None)?;
        save_acp_profile(
            &fixture,
            "removed-child",
            "soon-removed",
            crate::AgentWorkspaceMode::Directory,
        )?;
        save_host_mcp_native_profile(&fixture, "http://127.0.0.1:9".into())?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let missing = host
            .spawn(
                call(&host, &caller, "missing-profile"),
                acp_spawn_request("absent-profile", serde_json::json!([]))?,
            )
            .await
            .expect_err("missing Profile must fail before reservation");
        let ControlError::Service(source) = &missing else {
            panic!("missing Profile did not fail configuration: {missing:?}");
        };
        assert!(
            matches!(
                source.downcast_ref::<crate::session::ThreadAssemblyError>(),
                Some(crate::session::ThreadAssemblyError::Configuration(
                    pl_studio_config::ConfigRuntimeError::Core(pl_protocol::PureError::ConfigError(message))
                )) if message.contains("absent-profile")
            ),
            "{missing:?}"
        );
        assert_eq!(fixture.business_sessions()?.len(), 1);
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        assert_eq!(owner.0.state().session.unpublished_children().count(), 0);

        assert!(host.catalog.profiles.iter().any(|profile| {
            profile.definition.definition_id == "host-mcp-native"
                && matches!(profile.binding, crate::AgentBinding::Native(_))
        }));
        let native_with_session_options = host
            .spawn(
                call(&host, &caller, "native-with-acp-config"),
                acp_spawn_request("host-mcp-native", serde_json::json!([]))?,
            )
            .await
            .expect_err("real Native Profile must reject even empty ACP configuration");
        assert!(
            native_with_session_options
                .to_string()
                .contains("selected role does not support sessionOptions"),
            "{native_with_session_options:#}"
        );
        let accounts = config.read_acp_definitions();
        let entry = &accounts.definitions["soon-removed"];
        config.delete_acp_definition("soon-removed", entry.document_revision)?;
        let absent = host
            .spawn(
                call(&host, &caller, "removed-account"),
                acp_spawn_request("removed-child", serde_json::json!([]))?,
            )
            .await
            .expect_err("removed ACP account must not open a child");
        assert!(
            absent.to_string().contains("unknown ACP account"),
            "{absent:#}"
        );
        assert_eq!(fixture.business_sessions()?.len(), 1);
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        assert_eq!(owner.0.state().session.unpublished_children().count(), 0);
        assert_eq!(
            fixture.runtime.store.product().catalog().sessions().len(),
            1
        );
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn acp_spawn_with_stale_connection_revision_discards_its_reservation() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let scenario = async {
        let config = &fixture.runtime.config_runtime;
        let definitions = config.read_acp_definitions();
        let mut child_account = definitions.definitions["business-peer"].definition.clone();
        child_account.id = "changing-peer".into();
        child_account.display_name = "Changing peer".into();
        config.save_acp_definition(&child_account, None)?;
        save_acp_profile(
            &fixture,
            "changing-child",
            "changing-peer",
            crate::AgentWorkspaceMode::Directory,
        )?;
        let (owner, caller, mut host) = Box::pin(host(&fixture, false)).await?;

        // Admission captures the old account before reserving the child. Hold the
        // real worker there without making SQLite contention part of the scenario.
        let preparation_hold = host.pause_child_preparation_for_test();
        let spawn = host.spawn(
            call(&host, &caller, "change-admitted-account"),
            acp_spawn_request("changing-child", serde_json::json!([]))?,
        );
        tokio::pin!(spawn);
        let admission = async {
            loop {
                if let Some((id, _)) = owner.0.state().session.unpublished_children().next() {
                    return id.clone();
                }
                tokio::task::yield_now().await;
            }
        };
        let child_id = tokio::select! {
            result = &mut spawn => anyhow::bail!("spawn settled before preparation was released: {result:?}"),
            id = tokio::time::timeout(Duration::from_secs(3), admission) => id?,
        };
        assert!(owner.resident_acp(&child_id)?.is_none());
        assert_eq!(fixture.business_sessions()?.len(), 1);
        let before = config.read_acp_definitions();
        let entry = &before.definitions["changing-peer"];
        child_account
            .env
            .insert("ACP_FIXTURE_REVISION".into(), "updated".into());
        let updated = config.save_acp_definition(&child_account, Some(entry.document_revision))?;
        assert_ne!(
            updated.acp.definitions["changing-peer"].connection_revision,
            entry.connection_revision
        );
        drop(preparation_hold);

        let error = tokio::time::timeout(Duration::from_secs(10), spawn)
            .await?
            .expect_err("reserved child must not connect under an old definition");
        let ControlError::Service(source) = &error else {
            panic!("stale connection did not fail ACP preparation: {error:?}");
        };
        let Some(crate::session::ThreadAssemblyError::Resource {
            operation: "prepare ACP child",
            source,
        }) = source.downcast_ref::<crate::session::ThreadAssemblyError>()
        else {
            panic!("stale connection did not settle unpublished cleanup: {error:?}");
        };
        let failure = source
            .downcast_ref::<crate::AcpBusinessFailure>()
            .context("typed ACP preparation error")?;
        assert_eq!(failure.kind, crate::AcpBusinessFailureKind::Preparation);
        assert_eq!(
            failure.message,
            "ACP account connection is closing or stale"
        );
        assert!(fixture.runtime.store.directory_member(&child_id)?.is_none());
        assert!(owner.resident_acp(&child_id)?.is_none());
        assert!(owner.child_wake_bindings(&child_id).is_empty());
        assert_eq!(owner.0.state().session.unpublished_children().count(), 0);
        assert_eq!(fixture.business_sessions()?.len(), 1);
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

async fn peer_gate(fixture: &Fixture, name: &str) -> Result<tokio::net::TcpListener> {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    std::fs::write(
        fixture.home.path().join(name),
        listener.local_addr()?.port().to_string(),
    )?;
    Ok(listener)
}

async fn receive_peer_gate(
    listener: &tokio::net::TcpListener,
) -> Result<(String, tokio::net::tcp::OwnedWriteHalf)> {
    use tokio::io::AsyncBufReadExt;
    let (socket, _) = listener.accept().await?;
    let (read, write) = socket.into_split();
    let mut session_id = String::new();
    tokio::io::BufReader::new(read)
        .read_line(&mut session_id)
        .await?;
    Ok((session_id.trim_end().to_owned(), write))
}

#[tokio::test]
async fn explicit_acp_root_close_cancels_gated_child_open_before_joining() -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let fixture = Fixture::new("child-open-gated").await?;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let root = owner
            .resident_acp(caller.thread_id.as_str())?
            .context("ACP root")?;
        let gate = peer_gate(&fixture, "open-gate-port").await?;
        let spawn = host.spawn(
            call(&host, &caller, "child-open"),
            acp_spawn_request("acp-child", serde_json::json!([]))?,
        );
        tokio::pin!(spawn);
        let (remote, mut release) = tokio::select! {
            result = &mut spawn => anyhow::bail!("spawn settled before remote open gate: {result:?}"),
            event = tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)) => event??,
        };
        assert_eq!(remote, "remote-2");
        let (child_id, cancellation) = {
            let state = owner.0.state();
            let (id, admission) = state
                .session
                .activation
                .preparing_children()
                .next()
                .context("reservation for the held remote open")?;
            assert!(state.session.is_unpublished_child(id));
            (id.clone(), admission.cancellation.clone())
        };
        let close = fixture
            .runtime
            .acp()
            .close_session(acp_target(&caller, &root));
        tokio::pin!(close);
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => None,
                result = &mut close => Some(result),
            }
        })
        .await?;
        assert!(
            cancellation.is_cancelled(),
            "root close never signalled the child reservation"
        );
        release.write_all(b"1").await?;
        let (closed, spawned) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(
                async {
                    match closed {
                        Some(result) => result,
                        None => close.await,
                    }
                },
                spawn
            )
        })
        .await?;
        assert!(
            spawned.is_err(),
            "cancelled unpublished child must not have a receipt"
        );
        let closed = closed?;
        assert!(
            closed.local_complete && closed.owner_failures.is_empty(),
            "{closed:?}"
        );
        assert!(fixture.runtime.store.directory_member(&child_id)?.is_none());
        assert!(owner.resident_acp(&child_id)?.is_none());
        assert!(owner.child_wake_bindings(&child_id).is_empty());
        assert_eq!(owner.0.state().session.unpublished_children().count(), 0);
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn closing_published_acp_child_cancels_first_input_at_config_readback() -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let fixture = Fixture::new("child-config-gated").await?;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        configure_parent_format(&fixture, &owner, &caller).await?;
        let gate = peer_gate(&fixture, "config-gate-port").await?;
        let spawn = host.spawn(
            call(&host, &caller, "child-config"),
            acp_spawn_request(
                "acp-child",
                serde_json::json!([{"id":"format","value":"plain"}]),
            )?,
        );
        tokio::pin!(spawn);
        let (remote, mut release) = tokio::select! {
            result = &mut spawn => anyhow::bail!("spawn settled before remote config gate: {result:?}"),
            event = tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)) => event??,
        };
        assert_eq!(remote, "remote-2");
        let rows = host
            .list(call(&host, &caller, "published-during-config"))
            .await?;
        let row = rows
            .iter()
            .find(|row| row["parentId"] == caller.agent_id.as_str())
            .context("child must already be published")?;
        let agent = crate::AgentId::new(row["id"].as_str().context("child agentId")?)?;
        let child = fixture
            .runtime
            .workspaces
            .directory_state
            .member_identity(&caller.session_id, &agent)
            .context("published identity")?;
        let id = child.thread_id.as_str();
        let resources = owner.resident_acp(id)?.context("ACP child")?;
        let close = fixture
            .runtime
            .acp()
            .close_session(acp_target(&child, &resources));
        tokio::pin!(close);
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                result = &mut close => anyhow::bail!("close settled before cancellation: {result:?}"),
                () = resources.cancellation.cancelled() => Ok(()),
            }
        }).await??;
        release.write_all(b"1").await?;
        let (closed, spawned) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(close, spawn)
        })
        .await?;
        let spawned = spawned?;
        assert!(!spawned.receipt.message_accepted);
        assert!(spawned.receipt.run_ref.is_none());
        assert!(matches!(&spawned.message_error, Some(ControlError::Closed)));
        assert_eq!(
            published_spawn_identity(&fixture, &caller, &spawned)?.thread_id,
            child.thread_id
        );
        let closed = closed?;
        assert!(
            closed.local_complete && closed.owner_failures.is_empty(),
            "{closed:?}"
        );
        assert!(owner.resident_acp(id)?.is_none());
        assert!(owner.child_wake_bindings(id).is_empty());
        assert!(super::saved_config::load(fixture.runtime.store.product().paths(), id)?.is_none());
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn acp_publication_ack_failure_preserves_closeable_child_across_restart() -> Result<()> {
    use sea_orm::ConnectionTrait;

    let fixture = Fixture::new("replay").await?;
    let mut published = None;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let store = &fixture.runtime.store;
        store
            .database()
            .execute_unprepared(
                "CREATE TRIGGER reject_child_publication BEFORE UPDATE ON studio_objects
             WHEN NEW.object_kind='threadPreparation'
               AND json_extract(OLD.payload_json,'$.published')=0
               AND json_extract(NEW.payload_json,'$.published')=1
             BEGIN SELECT RAISE(ABORT,'controlled ACP child publication rejection'); END",
            )
            .await?;
        let spawn = host
            .spawn(
                call(&host, &caller, "reject-publication-ack"),
                acp_spawn_request("acp-child", serde_json::json!([]))?,
            )
            .await;
        store
            .database()
            .execute_unprepared("DROP TRIGGER reject_child_publication")
            .await?;
        let spawn = spawn?;
        let error = spawn
            .message_error
            .as_ref()
            .context("failed SQLite publication ACK")?;
        let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
        let mut controlled_fault = false;
        while let Some(cause) = source {
            controlled_fault |= cause.downcast_ref::<sea_orm::DbErr>().is_some_and(|error| {
                error
                    .to_string()
                    .contains("controlled ACP child publication rejection")
            });
            source = cause.source();
        }
        assert!(controlled_fault, "{error:?}");
        assert!(!spawn.receipt.message_accepted);
        assert!(spawn.receipt.run_ref.is_none());
        let child = published_spawn_identity(&fixture, &caller, &spawn)?;
        let id = child.thread_id.as_str();
        assert!(
            !store
                .thread_preparation(id)
                .await?
                .context("durable preparation")?
                .published
        );
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        assert_eq!(owner.0.state().session.unpublished_children().count(), 0);
        assert!(owner.child_wake_bindings(id).is_empty());

        let resources = owner.resident_acp(id)?.context("published ACP child")?;
        let closed = fixture
            .runtime
            .acp()
            .close_session(acp_target(&child, &resources))
            .await?;
        assert!(
            closed.local_complete && closed.owner_failures.is_empty(),
            "{closed:?}"
        );
        assert!(owner.resident_acp(id)?.is_none());
        assert!(store.directory_member(id)?.is_some());
        published = Some((caller, child));
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await?;
    let (caller, child) = published.context("published directory identities")?;
    let runtime = rebuild_collaboration_runtime(&fixture).await?;
    let scenario = async {
        let id = child.thread_id.as_str();
        let store = &runtime.store;
        assert!(
            store
                .thread_preparation(id)
                .await?
                .context("preserved ACP preparation")?
                .published
        );
        let durable = store
            .directory_member(id)?
            .context("startup retained published ACP child")?;
        assert_eq!(durable.agent.agent_id, child.agent_id.as_str());
        assert_eq!(
            durable.agent.parent_agent_id.as_deref(),
            Some(caller.agent_id.as_str())
        );
        let (owner, host) = recover_collaboration_root(&fixture, &runtime, &caller).await?;
        let closed = host
            .close(
                call(&host, &caller, "close-after-reconciliation"),
                child.agent_id.as_str(),
                pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
            )
            .await?;
        assert!(closed.error.is_none(), "{closed:?}");
        assert!(closed.agents[0].execution_closed);
        assert!(owner.resident_acp(id)?.is_none());
        assert!(peer_prompt_sessions(&fixture)?.is_empty());
        Ok(())
    };
    close_runtime(
        &runtime,
        &fixture.workspace.id,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

async fn rebuild_collaboration_runtime(fixture: &Fixture) -> Result<crate::StudioRuntime> {
    Ok(
        crate::StudioRuntime::initialize(crate::StudioRuntimeOptions {
            studio_home: Some(fixture.home.path().join("studio")),
            host: crate::StudioHostKind::Test,
            ..crate::StudioRuntimeOptions::desktop()
        })
        .await?,
    )
}

async fn recover_collaboration_root(
    fixture: &Fixture,
    runtime: &crate::StudioRuntime,
    caller: &crate::AgentThreadIdentity,
) -> Result<(SessionRuntime, StudioAgentHost)> {
    let revision = runtime.config_runtime.read_acp_definitions().definitions["business-peer"]
        .connection_revision;
    let mut opened = runtime
        .acp()
        .open_session(OpenAcpSessionRequest {
            account_id: "business-peer".into(),
            expected_connection_revision: revision,
            workspace_id: fixture.workspace.id.clone(),
            thread_id: Some(caller.thread_id.to_string()),
            intent: AcpOpenIntent::Recover {
                session_id: "remote-one".into(),
            },
        })
        .await?;
    Fixture::ready(&mut opened).await?;
    opened.completion.wait().await?;
    let owner = runtime
        .session_commands
        .domain
        .table()
        .get(&caller.session_id)
        .context("recovered Session owner")?;
    let resources = owner
        .resident_acp(caller.thread_id.as_str())?
        .context("recovered ACP root")?;
    let profiles = runtime.config_runtime.agent_profiles_snapshot()?;
    let selection = runtime.config_runtime.read()?.config.delegation;
    let host = owner.acp_agent_host(caller, &resources, &profiles, selection)?;
    Ok((owner, host))
}

#[tokio::test]
async fn explicit_child_config_survives_runtime_rebuild_without_parent_config_drift() -> Result<()>
{
    use serde_json::json;

    let fixture = Fixture::new("child-config").await?;
    let mut published = None;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        configure_parent_format(&fixture, &owner, &caller).await?;
        let spawn = host
            .spawn(
                call(&host, &caller, "explicit-config"),
                acp_spawn_request(
                    "acp-child",
                    json!([
                        {"id":"format","value":"plain"},
                        {"id":"explain","value":true},
                    ]),
                )?,
            )
            .await?;
        assert!(spawn.receipt.message_accepted, "{:?}", spawn.message_error);
        let child = published_spawn_identity(&fixture, &caller, &spawn)?;
        let id = child.thread_id.as_str();
        let resources = owner.resident_acp(id)?.context("configured ACP child")?;
        let done = completion(&resources, 0).await?;
        assert!(done.result.is_ok(), "{:?}", done.result);
        let (_, evt, _) = acp_parent_report(&owner, &caller, None).await?;
        let report_ref = evt["messageId"]
            .as_str()
            .context("original report reference")?;
        let desired = super::saved_config::load(fixture.runtime.store.product().paths(), id)?
            .context("confirmed child DesiredConfig")?;
        assert_eq!(desired.selections.len(), 2);
        assert_eq!(desired.selections[0].id.to_string(), "format");
        assert_eq!(
            desired.selections[0].value,
            crate::acp_schema::SessionConfigOptionValue::ValueId {
                value: "plain".into()
            }
        );
        assert_eq!(desired.selections[1].id.to_string(), "explain");
        assert_eq!(
            desired.selections[1].value,
            crate::acp_schema::SessionConfigOptionValue::Boolean { value: true }
        );
        published = Some((
            caller,
            child,
            resources.generation.clone(),
            report_ref.to_owned(),
            desired,
        ));
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await?;
    let (caller, child, generation, old_report, desired) =
        published.context("original child run")?;
    let runtime = rebuild_collaboration_runtime(&fixture).await?;
    let scenario = async {
        let (owner, host) = recover_collaboration_root(&fixture, &runtime, &caller).await?;
        let id = child.thread_id.as_str();
        assert!(
            owner.resident_acp(id)?.is_none(),
            "cold child must not be opened by the parent"
        );
        let accepted = host
            .send(
                call(&host, &caller, "run-recovered-child"),
                AgentMessage {
                    id: "after-runtime-rebuild".into(),
                    target: child.agent_id.to_string(),
                    message: "check restored config".into(),
                },
            )
            .await?;
        let resources = owner.resident_acp(id)?.context("new incarnation")?;
        assert_ne!(resources.generation, generation);
        let done = completion(&resources, 0).await?;
        assert!(done.result.is_ok(), "{:?}", done.result);
        let (_, event, report) = acp_parent_report(&owner, &caller, None).await?;
        assert_ne!(event["messageId"], old_report);
        assert_eq!(report["runRef"], accepted.run_ref);
        assert_eq!(report["generation"], resources.generation);
        assert_eq!(
            super::saved_config::load(runtime.store.product().paths(), id)?,
            Some(desired)
        );
        let observed =
            std::fs::read_to_string(fixture.home.path().join("business-prompt-configs.jsonl"))?;
        let observed = observed
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        assert_eq!(
            observed,
            vec![json!({"sessionId":"remote-2","format":"plain","explain":true}); 2]
        );
        Ok(())
    };
    close_runtime(
        &runtime,
        &fixture.workspace.id,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn cancelled_and_rejected_acp_spawn_reclaim_unpublished_capacity() -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let fixture = Fixture::new("child-open-rejection-gated").await?;
    let scenario = async {
        let project = fixture.home.path().join("workspace");
        init_close_test_repo(&project)?;
        save_profile_for_workspace(&fixture, crate::AgentWorkspaceMode::Worktree)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;

        let permit = owner.agent_operation(caller.thread_id.as_str()).await;
        let context = call(&host, &caller, "cancel-before-open");
        let cancellation = context.cancellation.clone();
        let pending = host.spawn(
            context,
            acp_spawn_request("acp-child", serde_json::json!([]))?,
        );
        tokio::pin!(pending);
        assert!(futures::poll!(&mut pending).is_pending());
        cancellation.cancel();
        drop(permit);
        assert!(matches!(pending.await, Err(ControlError::Closed)));
        assert_eq!(owner.0.state().session.unpublished_children().count(), 0);
        assert_eq!(fixture.business_sessions()?.len(), 1);

        let gate = peer_gate(&fixture, "open-gate-port").await?;
        for (index, keep_user_file) in [false, true].into_iter().enumerate() {
            let spawn = host.spawn(
                call(
                    &host,
                    &caller,
                    &format!("rejected-after-reservation-{index}"),
                ),
                acp_spawn_request("acp-child", serde_json::json!([]))?,
            );
            tokio::pin!(spawn);
            let (remote, mut release) = tokio::select! {
                result = &mut spawn => anyhow::bail!("spawn settled before peer rejection gate: {result:?}"),
                event = tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)) => event??,
            };
            assert_eq!(remote, format!("remote-{}", index + 2));
            let child_id = owner
                .0
                .state()
                .session
                .unpublished_children()
                .next()
                .context("private ACP reservation")?
                .0
                .clone();
            let sessions = fixture.business_sessions()?;
            let checkout = std::path::PathBuf::from(
                sessions[index + 1]["cwd"]
                    .as_str()
                    .context("private checkout")?,
            );
            assert_ne!(checkout, project);
            assert!(checkout.is_dir());
            let user_file = checkout.join(".anywork/keep-user-content.txt");
            let pool_ignore = checkout
                .join(pl_tool::workspace::SESSIONS_POOL)
                .join(".gitignore");
            if keep_user_file {
                std::fs::write(&user_file, "not part of the child SessionFiles")?;
                std::fs::write(&pool_ignore, "*\n# user rule\n")?;
            }
            release.write_all(b"1").await?;
            let error = tokio::time::timeout(Duration::from_secs(15), spawn)
                .await?
                .expect_err("rejected peer open must not publish");
            let rendered = format!("{error:?}");
            assert!(
                rendered.contains("fixture rejected gated child open"),
                "{rendered}"
            );
            assert!(!rendered.contains("thread_snapshot"), "{rendered}");
            if keep_user_file {
                assert!(
                    rendered
                        .contains("cleanup refused tracked, untracked or ignored local content"),
                    "{rendered}"
                );
                assert_eq!(
                    std::fs::read_to_string(&user_file)?,
                    "not part of the child SessionFiles"
                );
                assert_eq!(std::fs::read_to_string(&pool_ignore)?, "*\n# user rule\n");
                assert!(owner.0.state().session.is_unpublished_child(&child_id));
                std::fs::remove_file(user_file)?;
                std::fs::write(pool_ignore, pl_tool::workspace::POOL_GITIGNORE)?;
                owner.discard_unpublished_child(&child_id).await?;
            } else {
                assert!(!rendered.contains("SpawnCleanupError"), "{rendered}");
            }
            assert!(
                !checkout.exists(),
                "rejected ACP checkout was retained: {rendered}"
            );
            assert!(!git(&project, &["worktree", "list", "--porcelain"])?.contains(&child_id));
            assert!(fixture.runtime.store.directory_member(&child_id)?.is_none());
            assert!(owner.resident_acp(&child_id)?.is_none());
            assert!(owner.child_wake_bindings(&child_id).is_empty());
            let state = owner.0.state();
            assert_eq!(state.session.unpublished_children().count(), 0);
            assert_eq!(state.session.activation.preparing_children().count(), 0);
            state
                .session
                .require_child_capacity(caller.thread_id.as_str())?;
        }
        assert!(peer_prompt_sessions(&fixture)?.is_empty());

        std::fs::write(fixture.home.path().join("mode"), "replay")?;
        let (_, _, completed) = spawn_child(&fixture, &owner, &caller, &host, false).await?;
        assert!(completed.result.is_ok());
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn acp_first_prompt_lost_after_peer_receipt_is_not_replayed() -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let fixture = Fixture::new("child-prompt-gated").await?;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, true)).await?;
        let gate = peer_gate(&fixture, "prompt-gate-port").await?;
        let spawned = tokio::time::timeout(
            Duration::from_secs(10),
            host.spawn(
                call(&host, &caller, "lose-first-reply"),
                acp_spawn_request("acp-child", serde_json::json!([]))?,
            ),
        )
        .await??;
        assert!(
            spawned.receipt.message_accepted,
            "{:?}",
            spawned.message_error
        );
        let child = published_spawn_identity(&fixture, &caller, &spawned)?;
        let id = child.thread_id.as_str();
        let resources = owner.resident_acp(id)?.context("accepted ACP run owner")?;
        let (remote, mut release) =
            tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)).await??;
        assert_eq!(remote, "remote-one");
        let session = resources.session()?;
        let accepted = session
            .snapshot()
            .await?
            .active_run
            .context("admitted first prompt")?;
        assert_eq!(
            spawned.receipt.run_ref.as_deref(),
            Some(
                crate::session::run_ref::acp(
                    &resources.generation,
                    accepted.instance,
                    accepted.sequence,
                )
                .as_str()
            ),
        );
        let pid = fixture.pid("pid")?;
        release.write_all(b"x").await?;
        tokio::time::timeout(Duration::from_secs(10), session.wait_for_termination()).await?;
        let lost = session.snapshot().await?;
        assert!(lost.closing, "the lost original connection must terminate");
        if let Some(completed) = lost.last_completed {
            assert_eq!(completed.run, accepted);
            assert!(
                completed.result.is_err(),
                "missing reply must not become success"
            );
            wait_for_acknowledged_report(&resources, completed.completion_sequence).await?;
            assert!(owner.child_wake_bindings(id).is_empty());
        } else {
            assert_eq!(
                lost.active_run,
                Some(accepted),
                "original run outcome is unknown"
            );
        }
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if fixture.pid("pid")? != pid
                    && fixture
                        .runtime
                        .accounts()
                        .read_acp_auth_state()
                        .accounts
                        .iter()
                        .any(|account| {
                            account.account_id == "business-peer"
                                && matches!(account.connection, crate::AcpConnectionState::Ready)
                        })
                {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::task::yield_now().await;
            }
        })
        .await??;
        assert_eq!(peer_prompt_sessions(&fixture)?, ["remote-one"]);
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await?;
    assert_eq!(peer_prompt_sessions(&fixture)?, ["remote-one"]);
    Ok(())
}

#[tokio::test]
async fn closing_acp_child_settles_real_host_mcp_wait_for_its_run() -> Result<()> {
    let fixture = Fixture::new("collaboration-wait").await?;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let root = owner
            .resident_acp(caller.thread_id.as_str())?
            .context("ACP root")?;
        let gate = peer_gate(&fixture, "prompt-gate-port").await?;
        let spawned = tokio::time::timeout(
            Duration::from_secs(10),
            host.spawn(
                call(&host, &caller, "wait-on-child"),
                acp_spawn_request("acp-child", serde_json::json!([]))?,
            ),
        )
        .await??;
        let child = published_spawn_identity(&fixture, &caller, &spawned)?;
        let id = child.thread_id.as_str();
        let resources = owner.resident_acp(id)?.context("ACP child")?;
        let (remote, _release) =
            tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)).await??;
        assert_eq!(remote, "remote-2");
        let run_ref = spawned.receipt.run_ref.context("accepted run")?;
        std::fs::write(fixture.home.path().join("wait-run-ref"), &run_ref)?;
        let before = root.host_mcp_status().await["observedToolCalls"]
            .as_u64()
            .unwrap();
        fixture
            .runtime
            .acp()
            .prompt_session(
                acp_target(&caller, &root),
                vec![crate::acp_schema::ContentBlock::Text(
                    crate::acp_schema::TextContent::new("collaboration-wait-root"),
                )],
            )
            .await?;
        tokio::time::timeout(Duration::from_secs(10), async {
            while root.host_mcp_status().await["observedToolCalls"].as_u64() == Some(before) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(resources.session()?.snapshot().await?.active_run.is_some());
        let closed = fixture
            .runtime
            .acp()
            .close_session(acp_target(&child, &resources))
            .await?;
        assert!(
            closed.local_complete && closed.owner_failures.is_empty(),
            "{closed:?}"
        );
        let observed = completion(&root, 0).await?;
        assert!(observed.result.is_ok(), "{:?}", observed.result);
        let batch: serde_json::Value = serde_json::from_slice(&std::fs::read(
            fixture.home.path().join("wait-result.json"),
        )?)?;
        let settled = batch["settledTargets"]
            .as_array()
            .context("settled exact wait")?;
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0]["runRef"], run_ref);
        assert!(
            matches!(settled[0]["status"].as_str(), Some("cancelled" | "failed")),
            "{batch}"
        );
        let report = &settled[0]["reportRef"];
        assert!(report.is_string());
        assert_eq!(
            batch["events"]
                .as_array()
                .context("wait events")?
                .iter()
                .filter(|event| event["messageId"] == *report)
                .count(),
            1
        );
        assert!(owner.resident_acp(id)?.is_none());
        assert!(owner.child_wake_bindings(id).is_empty());
        assert_eq!(peer_prompt_sessions(&fixture)?, ["remote-2", "remote-one"]);
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn acp_child_terminal_delivery_overlaps_explicit_parent_close() -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let fixture = Fixture::new("child-prompt-gated").await?;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let root = owner
            .resident_acp(caller.thread_id.as_str())?
            .context("ACP root")?;
        let gate = peer_gate(&fixture, "prompt-gate-port").await?;
        let spawned = tokio::time::timeout(
            Duration::from_secs(10),
            host.spawn(
                call(&host, &caller, "terminal-during-close"),
                acp_spawn_request("acp-child", serde_json::json!([]))?,
            ),
        )
        .await??;
        let child = published_spawn_identity(&fixture, &caller, &spawned)?;
        let id = child.thread_id.as_str();
        let resources = owner.resident_acp(id)?.context("ACP child")?;
        let (_, mut release) =
            tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)).await??;
        // Hold only the existing root permit: the public close can seal root
        // admission, but cannot yet join the tree or close child report delivery.
        let root_permit = owner.agent_operation(caller.thread_id.as_str()).await;
        let close = fixture
            .runtime
            .acp()
            .close_session(acp_target(&caller, &root));
        tokio::pin!(close);
        assert!(futures::poll!(&mut close).is_pending());
        assert!(
            owner
                .0
                .state()
                .session
                .close
                .is_sealed(caller.thread_id.as_str())
        );
        release.write_all(b"1").await?;
        let done = completion(&resources, 0).await?;
        assert!(done.result.is_ok(), "{:?}", done.result);
        let (_, event, report) = acp_parent_report(&owner, &caller, None).await?;
        assert_eq!(
            report["runRef"].as_str(),
            spawned.receipt.run_ref.as_deref()
        );
        assert_eq!(event["messageKind"], "report");
        wait_for_acknowledged_report(&resources, done.completion_sequence).await?;
        drop(root_permit);
        let closed = tokio::time::timeout(Duration::from_secs(15), close).await??;
        assert!(
            closed.local_complete && closed.owner_failures.is_empty(),
            "{closed:?}"
        );
        assert!(owner.resident_acp(id)?.is_none());
        assert!(owner.resident_acp(caller.thread_id.as_str())?.is_none());
        assert!(owner.child_wake_bindings(id).is_empty());
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn closed_but_still_resident_acp_parent_does_not_block_child_settlement() -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let fixture = Fixture::new("child-prompt-gated").await?;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let root_id = caller.thread_id.as_str();
        let root = owner.resident_acp(root_id)?.context("ACP root")?;
        let gate = peer_gate(&fixture, "prompt-gate-port").await?;
        let spawned = host
            .spawn(
                call(&host, &caller, "terminal-after-parent-program-close"),
                acp_spawn_request("acp-child", serde_json::json!([]))?,
            )
            .await?;
        let child = published_spawn_identity(&fixture, &caller, &spawned)?;
        let id = child.thread_id.as_str();
        let resources = owner.resident_acp(id)?.context("ACP child")?;
        let (_, mut release) =
            tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)).await??;

        // Force the account-close ordering: the parent Program is gone, but
        // Session still owns its row while awaiting the child close.
        tokio::time::timeout(
            Duration::from_secs(15),
            root.join_close(crate::session::ClosePurpose::Preserve),
        )
        .await?
        .require_complete()?;
        assert!(owner.resident_acp(root_id)?.is_some());
        assert_eq!(
            root.program_owner
                .get()
                .context("parent Program")?
                .snapshot()
                .lifecycle,
            any_agent::thread::ThreadLifecycle::Closed
        );
        release.write_all(b"1").await?;
        let done = completion(&resources, 0).await?;
        assert!(done.result.is_ok(), "{:?}", done.result);
        wait_for_acknowledged_report(&resources, done.completion_sequence).await?;
        assert!(resources.delivery_error().is_none());
        assert!(owner.child_wake_bindings(id).is_empty());
        assert_eq!(peer_prompt_sessions(&fixture)?, ["remote-2"]);
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn list_agents_prefers_resident_acp_during_preparation_handoff() -> Result<()> {
    use crate::session::{Preparation, PreparedResources};

    let fixture = Fixture::new("replay").await?;
    let scenario = async {
        save_profile(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let (child, resources, _) = spawn_child(&fixture, &owner, &caller, &host, false).await?;
        let id = child.thread_id.as_str();
        // Recreate the overlap without timing the release of the real preparation.
        owner.0.state().session.activation.reserve(
            id,
            Preparation {
                resources: PreparedResources::Acp(resources.clone()),
                identity: Some(child.clone()),
                settlement: None,
                parent_id: Some(caller.thread_id.to_string()),
                cancellation: resources.cancellation.clone(),
                result: None,
            },
        );
        let rows = host.list(call(&host, &caller, "handoff")).await;
        owner.0.state().session.release_reservation(id);
        let rows = rows?;
        let mut matching = rows
            .iter()
            .filter(|row| row["id"] == child.agent_id.as_str());
        let resident = matching.next().context("resident ACP row")?;
        assert_eq!(resident["backend"], "acp");
        assert_eq!(resident["residency"], "resident");
        assert_eq!(resident["lifecycle"]["kind"], "open");
        assert!(
            matching.next().is_none(),
            "duplicate preparation row: {rows:?}"
        );
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn closed_parent_observer_cannot_retract_accepted_native_or_acp_send() -> Result<()> {
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, ReplyStage, Step};
    use serde_json::json;
    use tokio::io::AsyncWriteExt;

    let fixture = Fixture::new("child-prompt-gated").await?;
    let native = ReplyStage::new();
    let provider = FixtureServer::start(vec![
        Step::prompt(Protocol::Chat, "bootstrap", 0, Reply::HttpError {
            status: 400, code: "fixture".into(), message: "initial turn failed".into(),
        }),
        Step::prompt(Protocol::Chat, "followup", 1, native.gated(
            vec![json!({
                "id":"followup","model":"mixed-native-model",
                "choices":[{"index":0,"delta":{"role":"assistant","content":"Completed"},"finish_reason":null}],
            })],
            vec![json!({
                "id":"followup","model":"mixed-native-model",
                "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16},
            })],
        )),
    ]).await?;
    let scenario = async {
        save_profile(&fixture)?;
        save_host_mcp_native_profile(&fixture, provider.base_url())?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let root_id = caller.thread_id.as_str();
        let root = owner.resident_acp(root_id)?.context("ACP root")?;
        let (child, resources, first) =
            spawn_child(&fixture, &owner, &caller, &host, false).await?;
        let (cursor, _, _) = acp_parent_report(&owner, &caller, None).await?;
        wait_for_acknowledged_report(&resources, first.completion_sequence).await?;
        let request = host_mcp_native_spawn_request("bootstrap")?;
        let spawned = host
            .spawn(call(&host, &caller, "bootstrap"), request)
            .await?;
        let native_child = published_spawn_identity(&fixture, &caller, &spawned)?;
        acp_parent_report(&owner, &caller, Some(cursor)).await?;
        root.program_owner
            .get()
            .context("parent observation owner")?
            .close()
            .await?;
        assert!(!root.cancellation.is_cancelled());
        let gate = peer_gate(&fixture, "prompt-gate-port").await?;
        let send = |target: &crate::AgentThreadIdentity, message: &str| {
            host.send(
                call(&host, &caller, message),
                AgentMessage {
                    id: message.into(),
                    target: target.agent_id.to_string(),
                    message: message.into(),
                },
            )
        };
        let acp = send(&child, "first child task").await?;
        let sent = send(&native_child, "followup").await?;
        for receipt in [&acp, &sent] {
            let error = receipt
                .observation_error
                .as_deref()
                .context("parent observer error")?;
            assert!(error.contains("Do not replay"), "{error}");
        }
        let sequence = sent.sequence.context("accepted Native sequence")?;
        assert_ne!(Some(sequence), spawned.receipt.message_sequence);
        assert_eq!(
            sent.run_ref,
            crate::session::run_ref::native(native_child.thread_id.as_str(), sequence)
        );
        tokio::time::timeout(Duration::from_secs(10), native.wait_reached()).await?;
        let (remote, mut release) =
            tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)).await??;
        assert_eq!(remote, "remote-2");
        let run = resources
            .session()?
            .snapshot()
            .await?
            .active_run
            .context("ACP follow-up")?;
        assert_ne!(run, first.run);
        assert_eq!(
            acp.run_ref,
            crate::session::run_ref::acp(&resources.generation, run.instance, run.sequence)
        );
        owner.retire_acp_instance(root_id, &root).await?;
        release.write_all(b"1").await?;
        native.release();
        let done = completion(&resources, first.completion_sequence).await?;
        assert_eq!(done.run, run);
        wait_for_acknowledged_report(&resources, done.completion_sequence).await?;
        Ok(())
    };
    let result = std::panic::AssertUnwindSafe(Box::pin(scenario))
        .catch_unwind()
        .await;
    native.release();
    let closed = close_fixture(&fixture, result).await;
    let requests = provider.finish().await;
    closed?;
    assert_eq!(requests?.len(), 2, "Native bootstrap plus exactly one send");
    assert_eq!(peer_prompt_sessions(&fixture)?, ["remote-2", "remote-2"]);
    Ok(())
}

#[tokio::test]
async fn closed_parent_observer_cannot_retract_accepted_native_or_acp_spawn() -> Result<()> {
    use pl_provider_fixture::{FixtureServer, Protocol, ReplyStage, Step};
    use serde_json::json;
    use tokio::io::AsyncWriteExt;

    let fixture = Fixture::new("child-prompt-gated").await?;
    let native = ReplyStage::new();
    let provider = FixtureServer::start(vec![Step::prompt(
        Protocol::Chat,
        "first child task",
        0,
        native.gated(
            vec![json!({
                "id":"accepted-native","model":"mixed-native-model",
                "choices":[{"index":0,"delta":{"role":"assistant","content":"Native task completed"},"finish_reason":null}],
            })],
            vec![json!({
                "id":"accepted-native","model":"mixed-native-model",
                "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16},
            })],
        ),
    )]).await?;
    let scenario = async {
        save_profile(&fixture)?;
        save_host_mcp_native_profile(&fixture, provider.base_url())?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let root_id = caller.thread_id.as_str();
        let root = owner.resident_acp(root_id)?.context("ACP root")?;
        let core = root
            .program_owner
            .get()
            .context("parent observation owner")?;
        core.close().await?;
        assert!(
            !root.cancellation.is_cancelled(),
            "only the parent observation was closed"
        );
        let gate = peer_gate(&fixture, "prompt-gate-port").await?;

        let acp = host
            .spawn(
                call(&host, &caller, "acp-acceptance"),
                acp_spawn_request("acp-child", json!([]))?,
            )
            .await?;
        let native_spawn = host
            .spawn(
                call(&host, &caller, "native-acceptance"),
                host_mcp_native_spawn_request("first child task")?,
            )
            .await?;
        for spawned in [&acp, &native_spawn] {
            assert!(spawned.receipt.message_accepted);
            assert!(spawned.message_error.is_none());
            let error = spawned
                .receipt
                .observation_error
                .as_deref()
                .context("parent observer error")?;
            assert!(error.contains("Do not replay"), "{error}");
        }
        let child = published_spawn_identity(&fixture, &caller, &acp)?;
        let acp_resources = owner
            .resident_acp(child.thread_id.as_str())?
            .context("ACP child")?;
        let native_child = published_spawn_identity(&fixture, &caller, &native_spawn)?;
        let native_seq = native_spawn
            .receipt
            .message_sequence
            .context("accepted Native sequence")?;
        assert_eq!(
            native_spawn.receipt.run_ref.as_deref(),
            Some(
                crate::session::run_ref::native(native_child.thread_id.as_str(), native_seq)
                    .as_str()
            ),
        );
        let (remote, mut release) =
            tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)).await??;
        assert_eq!(remote, "remote-2");
        tokio::time::timeout(Duration::from_secs(10), native.wait_reached()).await?;
        let run = acp_resources
            .session()?
            .snapshot()
            .await?
            .active_run
            .context("ACP prompt in flight")?;
        assert_eq!(
            acp.receipt.run_ref.as_deref(),
            Some(
                crate::session::run_ref::acp(&acp_resources.generation, run.instance, run.sequence)
                    .as_str()
            ),
        );
        owner.retire_acp_instance(root_id, &root).await?;
        assert!(owner.resident_acp(root_id)?.is_none());
        release.write_all(b"1").await?;
        native.release();
        let done = completion(&acp_resources, 0).await?;
        assert_eq!(done.run, run);
        assert!(done.result.is_ok());
        wait_for_acknowledged_report(&acp_resources, done.completion_sequence).await?;
        assert_eq!(peer_prompt_sessions(&fixture)?, ["remote-2"]);
        Ok(())
    };
    let result = std::panic::AssertUnwindSafe(scenario).catch_unwind().await;
    native.release();
    let closed = close_fixture(&fixture, result).await;
    let requests = provider.finish().await;
    closed?;
    assert_eq!(
        requests?.len(),
        1,
        "Native input acceptance must not be replayed"
    );
    assert_eq!(peer_prompt_sessions(&fixture)?, ["remote-2"]);
    Ok(())
}

#[tokio::test]
async fn separate_acp_child_finishes_while_disconnected_parent_is_cold_without_replay() -> Result<()>
{
    use serde_json::json;
    use tokio::io::AsyncWriteExt;

    let fixture = Fixture::new("replay").await?;
    let child_peer = tempfile::tempdir_in(fixture.home.path())?;
    let scenario = async {
        let root = child_peer.path();
        std::fs::write(root.join("mode"), "child-prompt-gated")?;
        fixture
            .runtime
            .accounts()
            .save_acp(crate::UpdateAcpAccountRequest {
                operation_id: "save-independent-child-peer".into(),
                expected_document_revision: None,
                account: crate::AcpAccountUpdate {
                    billing_policy: None,
                    account_id: "child-peer".into(),
                    name: "Independent child peer".into(),
                    enabled: true,
                    command: Some("/usr/bin/python3".into()),
                    args: Some(vec![
                        fixture
                            .home
                            .path()
                            .join("peer.py")
                            .to_string_lossy()
                            .into_owned(),
                    ]),
                    template: None,
                    env: std::collections::BTreeMap::from([
                        (
                            "ACP_FIXTURE_ROOT".into(),
                            root.to_string_lossy().into_owned(),
                        ),
                        ("HOME".into(), root.to_string_lossy().into_owned()),
                        ("PYTHONNOUSERSITE".into(), "1".into()),
                    ]),
                },
            })?;
        save_acp_profile(
            &fixture,
            "independent-child",
            "child-peer",
            crate::AgentWorkspaceMode::Directory,
        )?;
        let (owner, caller, host) = Box::pin(host(&fixture, false)).await?;
        let root_id = caller.thread_id.as_str();
        let parent = owner.resident_acp(root_id)?.context("original ACP root")?;
        let gate = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        std::fs::write(
            root.join("prompt-gate-port"),
            gate.local_addr()?.port().to_string(),
        )?;
        let spawned = host
            .spawn(
                call(&host, &caller, "independent-child"),
                acp_spawn_request("independent-child", json!([]))?,
            )
            .await?;
        assert!(
            spawned.receipt.message_accepted,
            "{:?}",
            spawned.message_error
        );
        let child = published_spawn_identity(&fixture, &caller, &spawned)?;
        let resources = owner
            .resident_acp(child.thread_id.as_str())?
            .context("ACP child")?;
        let (remote, mut release) =
            tokio::time::timeout(Duration::from_secs(10), receive_peer_gate(&gate)).await??;
        assert_eq!(
            remote, "remote-one",
            "independent peer assigns its own session IDs"
        );
        let parent_pid = fixture.pid("pid")?;
        let child_pid: u32 = std::fs::read_to_string(root.join("pid"))?.parse()?;
        let child_start =
            pl_provider_fixture::proc_start_ticks(child_pid).context("child peer process")?;
        assert_ne!(parent_pid, child_pid);

        std::fs::write(fixture.home.path().join("mode"), "prompt-exit")?;
        fixture
            .runtime
            .acp()
            .prompt_session(
                acp_target(&caller, &parent),
                vec![crate::acp_schema::ContentBlock::Text(
                    crate::acp_schema::TextContent::new("disconnect only the parent peer"),
                )],
            )
            .await?;
        tokio::time::timeout(
            Duration::from_secs(10),
            parent.session()?.wait_for_termination(),
        )
        .await?;
        std::fs::write(fixture.home.path().join("mode"), "replay")?;
        owner.retire_acp_instance(root_id, &parent).await?;
        assert!(
            owner.resident_acp(root_id)?.is_none(),
            "parent must be cold at report delivery"
        );
        assert_eq!(
            pl_provider_fixture::proc_start_ticks(child_pid),
            Some(child_start)
        );
        assert!(resources.session()?.snapshot().await?.active_run.is_some());

        release.write_all(b"1").await?;
        let done = completion(&resources, 0).await?;
        assert!(done.result.is_ok());
        assert_eq!(done.summary, "actual answer");
        wait_for_acknowledged_report(&resources, done.completion_sequence).await?;
        assert!(
            owner.resident_acp(root_id)?.is_none(),
            "delivery must not activate the parent"
        );
        assert!(
            owner
                .child_wake_bindings(child.thread_id.as_str())
                .is_empty()
        );
        let (recovered, host) =
            recover_collaboration_root(&fixture, &fixture.runtime, &caller).await?;
        let new_parent = recovered.resident_acp(root_id)?.context("new ACP root")?;
        assert_ne!(new_parent.generation, parent.generation);
        let owner_core = new_parent
            .program_owner
            .get()
            .context("new parent observation owner")?;
        let inbox = owner_core.snapshot();
        assert!(
            inbox
                .inbox
                .iter()
                .all(|row| row.message.kind != any_agent::context::AgentMessageKind::Report)
        );
        assert!(
            inbox.consumed_message_identities.is_empty(),
            "no fabricated reliable delivery"
        );

        // The original remains readable from the live child, not a parent replay.
        let report_ref = format!(
            "studio.acp.{}:{}:{}:{}",
            child.agent_id.as_str().len(),
            child.agent_id,
            resources.generation,
            done.completion_sequence,
        );
        let detail = host
            .read_agent_session(
                call(&host, &caller, "read-cold-parent-original"),
                serde_json::from_value(json!({"target":child.agent_id,"reportRef":report_ref}))?,
            )
            .await?;
        let detail = serde_json::to_value(detail)?;
        assert_eq!(detail["reportRef"], report_ref);
        assert_eq!(detail["status"], "available");
        assert_eq!(detail["content"], "actual answer");
        assert_eq!(
            std::fs::read_to_string(root.join("business-prompt-sessions.jsonl"))?,
            "\"remote-one\"\n",
        );
        assert_eq!(peer_prompt_sessions(&fixture)?, ["remote-one"]);
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

#[tokio::test]
async fn native_child_rejects_service_replacement_before_hot_and_cold_model_work() -> Result<()> {
    use crate::studio::evaluation_identity::EvaluationGroup;
    use crate::studio::{StudioHostKind, StudioRuntime, StudioRuntimeOptions};
    use pl_model::{
        config::{AccountConfig, AccountId},
        model::CatalogModel,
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
                vec![CatalogModel::compatible("route-test-model")],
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
