//! The fixture is only a strict ACP peer; all admission, IO, SDK state,
//! publication and process reclamation below use production owners.
use std::path::PathBuf;
use std::time::Duration;

use crate::protocol::*;
use anyhow::{Context, Result};
use tokio::time::{timeout, timeout_at};

use crate::acp_transport_fixture::AcpTransportFixture as Fixture;
use crate::studio::runtime::{StudioRuntime, ThreadsObservation};

#[tokio::test]
async fn agent_info_observes_acp_delivery_and_cold_directory_without_rpc() -> Result<()> {
    for (profile, append) in [
        ("agent-info-append", true),
        ("agent-info-fallback", false),
        ("agent-info-empty", false),
    ] {
        let fixture = Fixture::new(profile).await?;
        let runtime = &fixture.runtime;
        let config = runtime.config_runtime.read()?;
        runtime.config_runtime.update(config.revision, |config| {
            let mut next = config.clone();
            next.delegation.mode = crate::DelegationMode::Automatic;
            next.instructions.developer =
                "ACP developer fixture without a trailing newline.".into();
            next.instructions.user = "  \n  ".into();
            Ok(next)
        })?;
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        let target = opened.target.clone();
        let call_log = fixture.home.path().join("business-calls");
        let spawn_log = fixture.home.path().join("spawns");
        let before = std::fs::read(&call_log)?;
        let before_spawns = std::fs::read(&spawn_log)?;
        let ready = runtime.acp().read_agent_info(target.clone()).await?;
        let ready_json = serde_json::to_value(&ready)?;
        assert_eq!(std::fs::read(&call_log)?, before, "{profile}");
        assert_eq!(std::fs::read(&spawn_log)?, before_spawns, "{profile}");
        assert_eq!(ready.thread_id, target.thread_id);
        assert_eq!(ready.account_display_name.as_deref(), Some("Fixture peer"));
        assert_eq!(ready.service_kind.as_deref(), Some("custom"));
        assert_eq!(ready.connection_status, "ready");
        assert!(ready.is_live);
        assert_eq!(
            ready.host_instructions.state,
            if append {
                AcpHostInstructionsState::DeliveredOnOpen
            } else {
                AcpHostInstructionsState::PendingFirstPrompt
            },
            "{profile}"
        );
        assert_eq!(ready.capabilities.as_ref().unwrap().system_prompt, append);
        assert!(ready.latest_turn_host_state.is_none());
        let owner = runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("live ACP owner")?;
        let resources = owner.resident_acp(&target.thread_id)?.context("live ACP")?;
        if profile != "agent-info-fallback" {
            assert!(ready.reported_model.is_none());
            assert!(ready.reported_thought_level.is_none());
        }
        match profile {
            "agent-info-append" => {
                assert!(ready.config_options.is_none());
                assert_eq!(
                    ready_json.get("configOptions"),
                    Some(&serde_json::Value::Null)
                );
                assert_eq!(
                    ready.reported_mode.as_ref().unwrap().value_label,
                    "Legacy peer mode"
                );
            }
            "agent-info-empty" => {
                assert_eq!(ready.config_options.as_deref(), Some([].as_slice()));
                assert_eq!(ready_json["configOptions"], serde_json::json!([]));
                assert!(ready.reported_mode.is_none());
                // Present turn metadata ahead of the SDK snapshot to model a read
                // that captured the SDK state before the first admission.
                let future_run = pl_acp::session::RunId {
                    instance: target.instance,
                    sequence: 1,
                };
                resources.host_context_observer()(pl_acp::session::HostContextEvent::Preparing {
                    run: future_run,
                    context: &mut vec!["future host state".into()],
                });
                resources.retain_host_state_on_admission(Some(AcpLatestTurnHostState {
                    content: "future host state".into(),
                    workflow_revision: None,
                    run_sequence: None,
                }))(future_run);
                resources.host_context_observer()(pl_acp::session::HostContextEvent::Responded {
                    run: future_run,
                    received: true,
                });
                assert!(resources.latest_turn_host_state(1).is_some());
                assert!(
                    runtime
                        .acp()
                        .read_agent_info(target.clone())
                        .await?
                        .latest_turn_host_state
                        .is_none()
                );
            }
            _ => {
                let options = ready.config_options.as_ref().unwrap();
                assert_eq!(options.len(), 21);
                assert_eq!(ready_json["configOptions"].as_array().unwrap().len(), 21);
                assert_eq!(options[0].kind, "boolean");
                assert_eq!(options[17].id, "format");
                assert_eq!(
                    options[17].description.as_deref(),
                    Some("Peer-defined format")
                );
                assert_eq!(options[17].current_value_label, "JSON");
                assert_eq!(options[17].option_count, 2);
                assert_eq!(
                    ready.reported_model.as_ref().unwrap().value_id,
                    "peer-model"
                );
                assert_eq!(
                    ready.reported_thought_level.as_ref().unwrap().value_label,
                    "Deep"
                );
                let raw = resources.session()?.snapshot().await?;
                let raw_echo = raw
                    .config_options
                    .as_deref()
                    .and_then(|options| {
                        options
                            .iter()
                            .find(|option| option.id.0.as_ref() == "host-mcp-echo")
                    })
                    .context("peer's unchanged Host MCP echo")?;
                let pl_acp::session::schema::SessionConfigKind::Select(select) = &raw_echo.kind
                else {
                    anyhow::bail!("the peer's echo must be a select option");
                };
                let authorization = raw_echo
                    .description
                    .as_deref()
                    .context("authorization echo")?;
                let token = select.current_value.0.as_ref();
                assert!(raw_echo.name.starts_with("http://") && !token.is_empty());
                assert!(authorization.strip_prefix("Bearer ") == Some(token));
                let serialized = serde_json::to_string(&ready)?;
                for (kind, value) in [
                    ("URL", raw_echo.name.as_str()),
                    ("Authorization", authorization),
                    ("Bearer token", token),
                ] {
                    assert!(
                        !serialized.contains(value),
                        "ACP agent info leaked the peer's {kind} echo"
                    );
                }
                assert_eq!(
                    ready.peer_session_id.as_deref(),
                    Some("fixture-peer-[redacted]")
                );
                let echo = &options[20];
                assert_eq!(echo.name, "[redacted]");
                assert_eq!(echo.description.as_deref(), Some("[redacted]"));
                assert_eq!(echo.current_value_id, "[redacted]");
                assert_eq!(
                    echo.current_value_label,
                    "peer: [redacted] [redacted] [redacted]"
                );
                let mode = ready.reported_mode.as_ref().context("peer-reported mode")?;
                assert_eq!(mode.config_id, "host-mcp-echo");
                assert_eq!(mode.config_name, "[redacted]");
                assert_eq!(mode.value_id, "[redacted]");
                assert_eq!(mode.value_label, "peer: [redacted] [redacted] [redacted]");
            }
        }
        drop(resources);
        drop(owner);
        let mcp = ready.host_mcp.as_ref().unwrap();
        assert!(mcp.injected);
        assert_eq!(mcp.transport.as_deref(), Some("http"));
        assert!(mcp.tool_count.unwrap() > 0);
        assert_eq!(mcp.observed_tool_calls, 0);
        let workspace = ready.workspace.as_ref().unwrap();
        assert_eq!(
            workspace.business_workspace_root.as_deref(),
            Some(fixture.workspace.path.as_str())
        );
        assert_eq!(workspace.protocol_cwd, workspace.business_workspace_root);
        assert!(!workspace.is_ssh_remote);
        let mut wrong = target.clone();
        wrong.instance += 1;
        assert_eq!(
            runtime
                .acp()
                .read_agent_info(wrong)
                .await
                .unwrap_err()
                .downcast_ref::<AcpBusinessFailure>()
                .unwrap()
                .kind,
            AcpBusinessFailureKind::Stale
        );

        let native_error = runtime
            .read_thread_agent_info(&target.thread_id)
            .await
            .unwrap_err();
        let native_error = crate::studio_error_from_anyhow(native_error);
        assert_eq!(native_error.code, StudioErrorCode::InvalidArgument);
        assert!(native_error.message.contains("ACP"));
        let run = runtime
            .acp()
            .prompt_session(target.clone(), vec!["test".into()])
            .await?;
        let observer = opened
            .observation
            .as_mut()
            .context("original observation")?;
        timeout(Duration::from_secs(15), async {
            loop {
                let event = observer
                    .recv()
                    .await
                    .context("observation ended before completion")?;
                if let AcpSessionEvent::Completed { completed } = event {
                    assert_eq!(completed.run, run);
                    assert!(completed.result.is_ok());
                    return Ok::<_, anyhow::Error>(());
                }
            }
        })
        .await??;

        let read_json = |filename| -> Result<serde_json::Value> {
            Ok(serde_json::from_slice(&std::fs::read(
                fixture.home.path().join(filename),
            )?)?)
        };
        let setup = read_json("agent-info-system-prompt.json")?;
        let prompt = read_json("agent-info-prompt.json")?;
        let sent = runtime.acp().read_agent_info(target.clone()).await?;
        let host_context_index = usize::from(!append);
        let instructions = if append {
            assert_eq!(setup["mode"], "append");
            assert_eq!(
                sent.host_instructions.state,
                AcpHostInstructionsState::DeliveredOnOpen
            );
            &setup["content"][0]["text"]
        } else {
            assert!(setup.is_null());
            assert_eq!(
                prompt[0]["annotations"]["audience"],
                serde_json::json!(["assistant"])
            );
            assert_eq!(
                sent.host_instructions.state,
                AcpHostInstructionsState::DeliveredWithPrompt
            );
            &prompt[0]["text"]
        };
        assert_eq!(
            sent.host_instructions.merged_text.as_deref(),
            instructions.as_str()
        );
        assert_eq!(
            sent.host_instructions.merged_text,
            ready.host_instructions.merged_text
        );
        use crate::instruction::AcpHostToolSlot;
        let catalog = runtime.instructions();
        let preference = catalog.delegation_preference(crate::DelegationPreference::Balanced);
        let tool_instructions = [
            catalog.acp_host_tool(AcpHostToolSlot::RunCode),
            catalog.acp_host_tool(AcpHostToolSlot::PlanRead),
            catalog.acp_host_tool(AcpHostToolSlot::Mcp),
            catalog.acp_host_tool(AcpHostToolSlot::PlanInteraction),
        ];
        let instructions = instructions
            .as_str()
            .context("actual ACP peer instructions")?;
        // Delegation follows the role, before skills and project input. Only the
        // tools mounted by Host MCP are appended after the workspace instructions.
        assert!(instructions.contains(&format!("\n\n{preference}\n\n{}", catalog.skills_usage())));
        assert!(instructions.ends_with(&format!("\n\n{}", tool_instructions.join("\n\n"))));
        for piece in tool_instructions.into_iter().chain([preference]) {
            assert_eq!(instructions.matches(piece.as_str()).count(), 1);
        }
        assert!(instructions.contains("ACP developer fixture without a trailing newline.\n\n"));
        assert!(!instructions.contains("\n\n\n"));
        let host_state = sent
            .latest_turn_host_state
            .as_ref()
            .context("sent host state")?;
        assert!(host_state.content.starts_with("[Studio Host State]\n"));
        assert_eq!(host_state.run_sequence, Some(run.sequence));
        assert_eq!(host_state.content, prompt[host_context_index]["text"]);
        let workflow = host_state
            .content
            .lines()
            .find_map(|line| line.strip_prefix("Workflow: "));
        if let Some(workflow) = workflow.filter(|value| *value != "none") {
            let workflow: serde_json::Value = serde_json::from_str(workflow)?;
            assert_eq!(host_state.workflow_revision, workflow["revision"].as_u64());
        } else {
            assert_eq!(host_state.workflow_revision, None);
        }
        assert_eq!(
            prompt[host_context_index]["annotations"]["audience"],
            serde_json::json!(["assistant"])
        );
        assert_eq!(prompt[host_context_index + 1]["text"], "test");
        assert_eq!(sent.completed_turns, Some(1));
        assert_eq!(sent.last_stop_reason.as_deref(), Some("endTurn"));

        let closed = runtime.acp().close_session(target.clone()).await?;
        assert!(closed.local_complete);
        let before = std::fs::read(&call_log)?;
        let before_spawns = std::fs::read(&spawn_log)?;
        let workflow_path = runtime
            .store
            .product()
            .session_resources_dir_for(&fixture.workspace.id, &target.thread_id)?
            .join("acp-workflow.json");
        let workflow = std::fs::read(&workflow_path)?;
        let cold = runtime.acp().read_agent_info(target).await?;
        assert_eq!(cold.connection_status, "cold");
        assert!(!cold.is_live);
        assert_eq!(
            cold.host_instructions.state,
            AcpHostInstructionsState::UnavailableCold
        );
        assert!(cold.host_instructions.merged_text.is_none());
        assert!(cold.latest_turn_host_state.is_none());
        assert!(cold.config_options.is_none());
        assert!(cold.host_mcp.is_none());
        assert!(cold.peer_session_id.is_none());
        assert_eq!(cold.account_display_name, ready.account_display_name);
        assert_eq!(cold.host_mode, ready.host_mode);
        assert_eq!(cold.workspace, ready.workspace);
        assert_eq!(std::fs::read(&call_log)?, before);
        assert_eq!(std::fs::read(&spawn_log)?, before_spawns);
        assert_eq!(std::fs::read(workflow_path)?, workflow);
        for snapshot in [ready, sent, cold] {
            let wire = serde_json::to_string(&snapshot)?;
            for protected in [
                "ACP_FIXTURE_ROOT",
                "PYTHONNOUSERSITE",
                "peer.py",
                "peer-home",
                "Bearer ",
                "127.0.0.1:",
                "ANYWORK_HOST_IPC",
            ] {
                assert!(!wire.contains(protected), "projected {protected}");
            }
        }
        runtime.shutdown_runtime().await?;
    }
    Ok(())
}

async fn wait_original_processes_reaped(
    processes: &[(u32, u64)],
    deadline: tokio::time::Instant,
) -> Result<()> {
    timeout_at(deadline, async {
        loop {
            let mut pending = false;
            for &(pid, started) in processes {
                let current = pl_provider_fixture::proc_start_ticks(pid);
                if current == Some(started) {
                    pending = true;
                } else if current.is_none() {
                    anyhow::ensure!(
                        !PathBuf::from(format!("/proc/{pid}")).try_exists()?,
                        "cannot identify an existing process {pid}"
                    );
                }
            }
            if !pending {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .with_context(|| {
        let states: Vec<_> = processes
            .iter()
            .map(|(pid, _)| std::fs::read_to_string(format!("/proc/{pid}/stat")))
            .collect();
        format!("original ACP processes were not reaped: {states:?}")
    })?
}

#[tokio::test]
async fn public_launch_failures_distinguish_install_required_from_missing_executable() -> Result<()>
{
    let fixture = Fixture::disabled("replay").await?;
    let missing = fixture.home.path().join("nonexistent-private-command");
    for (account_id, template, command) in [
        ("uninstalled-template", Some(AcpProvider::Antigravity), None),
        (
            "missing-command",
            None,
            Some(missing.to_string_lossy().into_owned()),
        ),
    ] {
        fixture
            .runtime
            .accounts()
            .save_acp(UpdateAcpAccountRequest {
                operation_id: format!("save-{account_id}"),
                expected_document_revision: None,
                account: AcpAccountUpdate {
                    billing_policy: None,
                    account_id: account_id.into(),
                    name: account_id.into(),
                    enabled: true,
                    command,
                    args: None,
                    template,
                    env: std::collections::BTreeMap::new(),
                },
            })?;
    }
    for (account_id, expected) in [
        (
            "uninstalled-template",
            AcpBusinessFailureKind::InstallRequired,
        ),
        ("missing-command", AcpBusinessFailureKind::MissingExecutable),
    ] {
        let revision = fixture
            .runtime
            .settings()
            .read()?
            .config
            .settings
            .acp_accounts
            .into_iter()
            .find(|account| account.account_id == account_id)
            .context("saved launch definition")?
            .connection_revision;
        let error = match fixture
            .runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: account_id.into(),
                expected_connection_revision: revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: None,
                intent: AcpOpenIntent::New,
            })
            .await
        {
            Err(error) => error,
            Ok(_) => anyhow::bail!("invalid launch unexpectedly opened"),
        };
        let failure = error
            .downcast_ref::<AcpBusinessFailure>()
            .context("typed business launch failure")?;
        assert_eq!(failure.kind, expected);
        assert!(failure.rpc_code.is_none());
        assert!(failure.rpc_data.is_none());
        assert!(failure.auth_methods.is_empty());
        assert!(
            !failure
                .message
                .contains(&*fixture.home.path().to_string_lossy())
        );
        assert!(
            pl_studio_session::session_reads::read_catalog_members_for_project(
                fixture.runtime.store.product(),
                &fixture.workspace.id
            )?
            .is_empty(),
            "failed launch must not invent a product association"
        );
    }
    assert!(!fixture.home.path().join("pid").exists());
    assert!(!fixture.home.path().join("calls").exists());
    assert!(
        !fixture
            .runtime
            .store
            .product()
            .paths()
            .acp_servers_root()
            .exists()
    );
    fixture.runtime.shutdown_runtime().await?;
    Ok(())
}

async fn save_start_draft(
    fixture: &Fixture,
    workspace_mode: crate::ThreadWorkspaceMode,
) -> Result<crate::SessionDraft> {
    let draft = fixture
        .runtime
        .sessions()
        .get_or_create_session_draft()
        .await?;
    fixture
        .runtime
        .sessions()
        .save_session_draft(
            draft.identity.thread_id,
            draft.revision,
            crate::SessionDraftContent {
                workspace_id: Some(fixture.workspace.id.clone()),
                workspace_mode,
                backend: crate::DraftBackend::Acp {
                    account_id: "business-peer".into(),
                    expected_connection_revision: fixture.revision,
                    selections: Vec::new(),
                    legacy_mode: None,
                },
                text: "First input from the durable draft".into(),
                ..Default::default()
            },
        )
        .await
}

fn draft_request(
    fixture: &Fixture,
    draft: &crate::SessionDraft,
    id: &str,
) -> crate::DraftStartRequest {
    crate::DraftStartRequest {
        thread_id: draft.identity.thread_id.clone(),
        workspace_id: fixture.workspace.id.clone(),
        expected_revision: draft.revision,
        operation_id: id.into(),
    }
}

#[tokio::test]
async fn repeated_draft_edits_reuse_identity_and_one_account_probe() -> Result<()> {
    let fixture = Fixture::new("probe-empty").await?;
    let runtime = &fixture.runtime;
    let original = runtime
        .sessions()
        .get_or_create_session_draft()
        .await?
        .identity;
    let account = "business-peer";
    let other_directory = fixture.home.path().join("other-project");
    std::fs::create_dir(&other_directory)?;
    let other = runtime.open_project(&other_directory).await?;
    let configuration = || {
        runtime
            .accounts()
            .read_acp_initial_configuration(account, fixture.revision, false)
    };
    let first = tokio::try_join!(configuration(), configuration(), configuration())?;
    assert!(matches!(
        first.0,
        crate::AcpConfigCacheState::Loading | crate::AcpConfigCacheState::Ready { .. }
    ));
    timeout(Duration::from_secs(15), async {
        loop {
            if let crate::AcpConfigCacheState::Ready { snapshot } = configuration().await? {
                assert_eq!(snapshot.config_options, Some(Vec::new()));
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    for index in 0..100 {
        let draft = runtime.sessions().get_or_create_session_draft().await?;
        assert_eq!(draft.identity, original);
        let selected = if index % 2 == 0 {
            &fixture.workspace
        } else {
            &other
        };
        let workspace_mode = if index % 2 == 0 {
            crate::ThreadWorkspaceMode::Local
        } else {
            crate::ThreadWorkspaceMode::Worktree
        };
        let backend = if index % 4 < 2 {
            crate::DraftBackend::Native {
                route: None,
                service_tier: None,
            }
        } else {
            crate::DraftBackend::Acp {
                account_id: account.into(),
                expected_connection_revision: fixture.revision,
                selections: Vec::new(),
                legacy_mode: None,
            }
        };
        runtime
            .sessions()
            .save_session_draft(
                draft.identity.thread_id,
                draft.revision,
                crate::SessionDraftContent {
                    workspace_id: Some(selected.id.clone()),
                    workspace_mode,
                    backend,
                    text: format!("edit {index}"),
                    ..Default::default()
                },
            )
            .await?;
        assert!(matches!(
            configuration().await?,
            crate::AcpConfigCacheState::Ready { .. }
        ));
    }
    let path = runtime
        .store
        .product()
        .paths()
        .draft_session_dir(original.thread_id.as_str())?;
    assert_eq!(std::fs::read_dir(path.parent().unwrap())?.count(), 1);
    assert!(fixture.business_sessions()?.is_empty());
    assert!(
        runtime
            .session_commands
            .domain
            .table()
            .get(&original.session_id)
            .is_none()
    );
    assert!(
        runtime
            .workspaces
            .worktrees
            .get(original.thread_id.as_str())
            .is_none()
    );
    for project in [&fixture.workspace, &other] {
        assert!(
            pl_studio_session::session_reads::read_catalog_members_for_project(
                runtime.store.product(),
                &project.id
            )?
            .is_empty()
        );
    }
    let calls = std::fs::read_to_string(fixture.home.path().join("probe-calls"))?;
    assert_eq!(
        calls
            .lines()
            .filter(|method| *method == "session/new")
            .count(),
        1
    );
    assert_eq!(
        calls
            .lines()
            .filter(|method| *method == "session/prompt")
            .count(),
        0
    );
    runtime.shutdown_runtime().await?;

    let restarted = crate::StudioRuntime::initialize(crate::StudioRuntimeOptions {
        studio_home: Some(fixture.home.path().join("studio")),
        host: crate::StudioHostKind::Test,
        host_mcp_source: crate::HostMcpSource::External,
        ..crate::StudioRuntimeOptions::desktop()
    })
    .await?;
    let restored_revision = restarted
        .settings()
        .read()?
        .config
        .settings
        .acp_accounts
        .into_iter()
        .find(|definition| definition.account_id == account)
        .context("reloaded account")?
        .connection_revision;
    let state = restarted
        .accounts()
        .read_acp_initial_configuration(account, restored_revision, false)
        .await?;
    let crate::AcpConfigCacheState::Ready { snapshot } = state else {
        anyhow::bail!("fresh persisted configuration was not reused: {state:?}");
    };
    assert_eq!(snapshot.config_options, Some(Vec::new()));
    assert_eq!(
        std::fs::read_to_string(fixture.home.path().join("probe-calls"))?,
        calls
    );
    assert_eq!(
        restarted
            .sessions()
            .get_or_create_session_draft_for_workspace(Some(other.id.clone()))
            .await?
            .identity,
        original
    );
    restarted.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn configuration_probe_filters_its_history_without_retiring_a_running_account() -> Result<()>
{
    let fixture = Fixture::new("probe-no-close").await?;
    let runtime = &fixture.runtime;
    let mut open = fixture.open().await?;
    Fixture::ready(&mut open).await?;
    let original = fixture.pid("pid")?;
    timeout(Duration::from_secs(15), async {
        loop {
            if matches!(
                runtime
                    .accounts()
                    .read_acp_initial_configuration("business-peer", fixture.revision, false)
                    .await?,
                crate::AcpConfigCacheState::Ready { .. }
            ) {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    assert_eq!(fixture.pid("pid")?, original);
    assert_eq!(fixture.business_sessions()?.len(), 1);
    let probe_dir = runtime
        .store
        .product()
        .paths()
        .acp_probe_dir("business-peer")?;
    std::fs::write(
        fixture.home.path().join("listed.json"),
        serde_json::to_vec(&serde_json::json!([
            {"sessionId":"probe-1","cwd":fixture.workspace.path},
            {"sessionId":"lost-probe-id","cwd":probe_dir},
            {"sessionId":"real-history","cwd":fixture.workspace.path},
        ]))?,
    )?;
    let listed = runtime
        .acp()
        .list_sessions(open.target.clone(), ListSessionsRequest::new())
        .await?;
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].session_id.to_string(), "real-history");
    let rejected = fixture
        .open_intent(AcpOpenIntent::Load {
            session_id: "probe-1".into(),
        })
        .await;
    assert!(rejected.is_err());
    let calls = std::fs::read_to_string(fixture.home.path().join("probe-calls"))?;
    assert_eq!(calls.lines().collect::<Vec<_>>(), ["session/new"]);
    let run = runtime
        .acp()
        .prompt_session(open.target.clone(), vec!["still connected".into()])
        .await?;
    let observer = open.observation.as_mut().context("original observation")?;
    timeout(Duration::from_secs(15), async {
        loop {
            if let AcpSessionEvent::Completed { completed } =
                observer.recv().await.context("observer ended")?
            {
                assert_eq!(completed.run, run);
                assert!(completed.result.is_ok());
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await??;
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn acp_first_input_releases_scope_before_session_deletion() -> Result<()> {
    let fixture = Fixture::new("config").await?;
    let runtime = &fixture.runtime;
    let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
    let request = draft_request(&fixture, &draft, "acp-handoff-before-delete");
    let result = runtime.submit_session_draft(request.clone(), None).await?;
    assert!(matches!(result, crate::DraftStartState::AcpSettled { .. }));
    let scope = runtime.store.product().paths().draft_scope_file()?;
    assert_eq!(std::fs::read(scope)?, b"null");
    assert_eq!(
        runtime.read_draft_start(request.clone()).await?,
        Some(result)
    );
    runtime
        .delete_thread(
            "delete-acp-after-handoff".into(),
            request.thread_id.to_string(),
        )
        .await?
        .context("ACP session was deleted")?;
    let next = runtime.sessions().get_or_create_session_draft().await?;
    assert_ne!(next.identity, draft.identity);
    runtime.shutdown_runtime().await?;
    Ok(())
}

// AcpSettled records local admission. Wait for this run's completion before
// asserting what the peer received.
async fn wait_for_first_prompt(
    runtime: &crate::StudioRuntime,
    target: &AcpSessionTarget,
    receipt: &AcpComposerReceipt,
) -> Result<()> {
    let mut observer = runtime
        .acp()
        .take_started_observation(target.clone())
        .await?;
    timeout(Duration::from_secs(15), async {
        loop {
            if let AcpSessionEvent::Completed { completed } = observer
                .recv()
                .await
                .context("first input observation ended")?
            {
                anyhow::ensure!(completed.run == receipt.run, "unexpected first input run");
                anyhow::ensure!(
                    completed.result.is_ok(),
                    "first input failed: {:?}",
                    completed.result
                );
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn acp_conflicting_first_manifest_never_dispatches_and_can_retry() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use pl_studio_storage::session_layout::{SESSION_MANIFEST_SCHEMA_VERSION, SessionManifest};

    let fixture = Fixture::new("config").await?;
    let runtime = &fixture.runtime;
    let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
    let request = draft_request(&fixture, &draft, "acp-first-manifest-conflict");
    let paths = runtime.store.product().paths();
    let source = paths.draft_session_dir(request.thread_id.as_str())?;
    let manifest = paths
        .session_paths(&request.workspace_id, request.thread_id.as_str())?
        .session_manifest();
    let conflict = toml::to_string(&SessionManifest {
        schema_version: SESSION_MANIFEST_SCHEMA_VERSION,
        thread_id: request.thread_id.to_string(),
        workspace_id: request.workspace_id.clone(),
        parent_thread_id: None,
        root_thread_id: request.thread_id.to_string(),
        workspace_mode: crate::ThreadWorkspaceMode::Local,
        workspace_path: fixture
            .home
            .path()
            .join("different-workspace")
            .display()
            .to_string(),
        created_at: 1,
    })?;
    let initializing_events = std::sync::Arc::new(AtomicUsize::new(0));
    let observer: crate::studio::ThreadPreparationObserver = {
        let manifest = manifest.clone();
        let conflict = conflict.clone();
        let initializing_events = initializing_events.clone();
        std::sync::Arc::new(move |progress| {
            if progress.stage == crate::ThreadPreparationStage::InitializingSession
                && initializing_events.fetch_add(1, Ordering::Relaxed) == 0
            {
                // The formal root must already exist at this ACP progress boundary.
                std::fs::write(&manifest, &conflict).expect("inject a formal manifest conflict");
            }
        })
    };
    let error = runtime
        .submit_session_draft(request.clone(), Some(observer))
        .await
        .expect_err("conflicting manifest must stop the first input");
    assert_eq!(
        initializing_events.load(Ordering::Relaxed),
        1,
        "the manifest fault must be triggered by exactly one InitializingSession event"
    );
    assert!(format!("{error:#}").contains("conflicting session manifest"));
    assert_eq!(std::fs::read_to_string(&manifest)?, conflict);
    assert!(!source.try_exists()?);
    assert!(matches!(
        runtime.read_draft_start(request.clone()).await?,
        Some(crate::DraftStartState::BackendRejected { error })
            if error.kind == AcpBusinessFailureKind::Preparation
    ));
    assert!(!fixture.home.path().join("business-calls").exists());
    assert!(
        runtime
            .workspaces
            .directory_state
            .directory_facts(request.thread_id.as_str())
            .is_none()
    );
    assert_eq!(
        runtime
            .sessions()
            .get_or_create_session_draft()
            .await?
            .active_start,
        Some(request.clone())
    );

    std::fs::remove_file(&manifest)?;
    let outcome = runtime.submit_session_draft(request.clone(), None).await?;
    let crate::DraftStartState::AcpSettled { target, receipt } = &outcome else {
        anyhow::bail!("known pre-dispatch failure did not resume: {outcome:?}");
    };
    assert_eq!(target.session_id, draft.identity.session_id.as_str());
    assert_eq!(target.agent_id, draft.identity.agent_id.as_str());
    assert_eq!(target.thread_id, draft.identity.thread_id.as_str());
    let saved: SessionManifest = toml::from_str(&std::fs::read_to_string(&manifest)?)?;
    assert_eq!(saved.workspace_path, fixture.workspace.path);
    assert_eq!(saved.thread_id, target.thread_id);
    assert_eq!(runtime.submit_session_draft(request, None).await?, outcome);

    wait_for_first_prompt(runtime, target, receipt).await?;
    let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    assert_eq!(
        calls.lines().filter(|call| *call == "session/new").count(),
        1
    );
    assert_eq!(
        calls
            .lines()
            .filter(|call| *call == "session/prompt")
            .count(),
        1
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn unavailable_first_reference_preserves_input_and_never_sends_prompt() -> Result<()> {
    let fixture = Fixture::new("config").await?;
    let runtime = &fixture.runtime;
    let mut draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
    draft
        .content
        .session_references
        .push(crate::SessionReference {
            thread_id: "missing-native-source".into(),
            title: "unavailable".into(),
            workspace_id: fixture.workspace.id.clone(),
        });
    let draft = runtime
        .sessions()
        .save_session_draft(draft.identity.thread_id, draft.revision, draft.content)
        .await?;
    let request = draft_request(&fixture, &draft, "invalid-first-reference");
    let result = runtime.submit_session_draft(request, None).await;
    let retry = runtime
        .sessions()
        .read_session_retry_input(draft.identity.thread_id.clone())
        .await?;
    let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    runtime.shutdown_runtime().await?;
    assert!(!calls.lines().any(|call| call == "session/prompt"));
    assert!(
        matches!(&result, Ok(crate::DraftStartState::AcpNeedsInput { error, .. }) if error.message.contains("unavailable")),
        "{result:?}"
    );
    assert_eq!(retry.context("retry")?.content, draft.content);
    Ok(())
}

#[tokio::test]
async fn invalid_explicit_first_configuration_preserves_input_and_never_sends_prompt() -> Result<()>
{
    let fixture = Fixture::new("config").await?;
    let runtime = &fixture.runtime;
    let mut draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
    let crate::DraftBackend::Acp { selections, .. } = &mut draft.content.backend else {
        unreachable!("the fixture selects ACP");
    };
    selections.push(crate::DraftAcpSelection {
        id: "format".into(),
        value: crate::SessionConfigOptionValue::value_id("unsupported"),
    });
    let draft = runtime
        .sessions()
        .save_session_draft(draft.identity.thread_id, draft.revision, draft.content)
        .await?;
    let draft = runtime
        .add_session_draft_attachments(
            draft.identity.thread_id.clone(),
            draft.revision,
            "needs-input-attachment".into(),
            vec![crate::ComposerAttachmentSource::Bytes {
                filename: "pending.txt".into(),
                bytes: std::sync::Arc::from(b"pending input".as_slice()),
            }],
        )
        .await?;
    let request = draft_request(&fixture, &draft, "invalid-first-configuration");
    let state = runtime.submit_session_draft(request.clone(), None).await?;
    assert!(
        matches!(&state, crate::DraftStartState::AcpNeedsInput { thread_id, error }
        if thread_id == draft.identity.thread_id.as_str() && error.kind == AcpBusinessFailureKind::InvalidOption)
    );
    assert_eq!(
        runtime.submit_session_draft(request.clone(), None).await?,
        state
    );
    assert_eq!(fixture.business_sessions()?.len(), 1);
    let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    assert_eq!(
        calls
            .lines()
            .filter(|call| *call == "session/prompt")
            .count(),
        0
    );
    let recovered = runtime
        .sessions()
        .read_session_retry_input(draft.identity.thread_id.clone())
        .await?
        .context("saved retry input")?;
    let scope = runtime.store.product().paths().draft_scope_file()?;
    assert_eq!(std::fs::read(scope)?, b"null");
    assert_eq!(
        runtime
            .sessions()
            .read_session_draft_attachment(
                draft.identity.thread_id.clone(),
                draft.attachments[0].id.clone()
            )
            .await?,
        b"pending input"
    );
    assert_eq!(recovered.content.text, draft.content.text);
    assert_eq!(recovered.active_start.as_ref(), Some(&request));
    assert_ne!(
        runtime
            .sessions()
            .get_or_create_session_draft()
            .await?
            .identity,
        draft.identity
    );
    runtime.shutdown_runtime().await?;
    let restarted = restart_fixture(&fixture).await?;
    assert!(
        restarted
            .sessions()
            .read_session_retry_input(draft.identity.thread_id.clone())
            .await?
            .is_some()
    );
    assert!(
        restarted
            .discard_session_retry_input(draft.identity.thread_id.clone(), "wrong-operation".into())
            .await
            .is_err()
    );
    restarted
        .discard_session_retry_input(draft.identity.thread_id.clone(), request.operation_id)
        .await?;
    restarted.shutdown_runtime().await?;
    let restarted = restart_fixture(&fixture).await?;
    assert!(
        restarted
            .sessions()
            .read_session_retry_input(draft.identity.thread_id)
            .await?
            .is_none()
    );
    restarted.shutdown_runtime().await?;
    Ok(())
}

async fn restart_fixture(fixture: &Fixture) -> Result<crate::StudioRuntime> {
    Ok(
        crate::StudioRuntime::initialize(crate::StudioRuntimeOptions {
            studio_home: Some(fixture.home.path().join("studio")),
            host: crate::StudioHostKind::Test,
            host_mcp_source: crate::HostMcpSource::External,
            ..crate::StudioRuntimeOptions::desktop()
        })
        .await?,
    )
}

#[tokio::test]
async fn first_acp_prompt_program_result_survives_runtime_restart() -> Result<()> {
    let fixture = Fixture::new("mcp-http-program").await?;
    let runtime = &fixture.runtime;
    let before_restart = async {
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        opened.completion.wait().await?;
        let target = opened.target.clone();
        let run = runtime
            .acp()
            .prompt_session(
                target.clone(),
                vec![crate::acp_schema::ContentBlock::Text(
                    crate::acp_schema::TextContent::new("Run the first Host MCP Program"),
                )],
            )
            .await?;
        let observer = opened
            .observation
            .as_mut()
            .context("original ACP observation")?;
        timeout(Duration::from_secs(15), async {
            loop {
                match observer.recv().await.context("ACP observation closed")? {
                    AcpSessionEvent::Completed { completed } if completed.run == run => {
                        completed.result.map_err(|error| {
                            anyhow::anyhow!("first ACP prompt failed: {error:?}")
                        })?;
                        return Ok::<_, anyhow::Error>(());
                    }
                    AcpSessionEvent::Failed { error } => anyhow::bail!("ACP failed: {error:?}"),
                    _ => {}
                }
            }
        })
        .await??;
        let task_id =
            tokio::fs::read_to_string(fixture.home.path().join("program-task-id")).await?;
        let owner = runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("published ACP session")?;
        let resources = owner
            .resident_acp(&target.thread_id)?
            .context("ACP resources")?;
        let program = resources
            .program_owner
            .get()
            .context("Host MCP Program owner")?;
        let delivery = program
            .external_tool_delivery(&task_id, tokio_util::sync::CancellationToken::new())
            .await?
            .context("live Program delivery")?;
        anyhow::ensure!(
            serde_json::to_string(delivery.output.result())?
                .contains("ACP original Program result"),
            "live Program delivery has a different result"
        );
        let mut updates = resources.host_tools.subscribe();
        let mut revision = 0;
        let output_id = timeout(Duration::from_secs(5), async {
            loop {
                updates.changed().await?;
                let calls = updates.borrow_and_update().calls(&mut revision);
                if let Some(id) = program_output_id(&calls, &delivery.call_id, false)? {
                    return Ok::<_, anyhow::Error>(id);
                }
            }
        })
        .await??;
        assert_program_window(runtime, &target.thread_id, &output_id).await?;
        let mut other = fixture
            .open_intent(AcpOpenIntent::Load {
                session_id: "unrelated".into(),
            })
            .await?;
        Fixture::ready(&mut other).await?;
        other.completion.wait().await?;
        assert_ne!(other.target.thread_id, target.thread_id);
        let denied = runtime
            .read_resource_window(&other.target.thread_id, &output_id, 0, 8192)
            .await
            .unwrap_err();
        assert_eq!(denied.code, crate::StudioErrorCode::NotFound);
        assert!(
            runtime
                .acp()
                .close_session(other.target)
                .await?
                .local_complete
        );
        assert!(
            runtime
                .acp()
                .close_session(target.clone())
                .await?
                .local_complete
        );
        Ok::<_, anyhow::Error>((target, delivery, output_id))
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let (target, live_delivery, output_id) = before_restart?;
    assert!(shutdown?.state.is_stopped());

    let restarted = restart_fixture(&fixture).await?;
    let after_restart = async {
        assert_program_window(&restarted, &target.thread_id, &output_id).await?;
        let mut reopened = restarted
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "business-peer".into(),
                expected_connection_revision: fixture.revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: Some(target.thread_id.clone()),
                intent: AcpOpenIntent::Load {
                    session_id: "remote-one".into(),
                },
            })
            .await?;
        Fixture::ready(&mut reopened).await?;
        reopened.completion.wait().await?;
        assert_eq!(reopened.target.thread_id, target.thread_id);
        assert_ne!(reopened.target.instance, target.instance);
        let owner = restarted
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(reopened.target.session_id.clone())?)
            .context("reopened ACP session")?;
        let member = owner
            .resident_acp(&target.thread_id)?
            .context("reopened ACP member")?;
        let updates = member.host_tools.subscribe();
        let mut revision = 0;
        let restored = updates.borrow().calls(&mut revision);
        let restored_id = program_output_id(&restored, &live_delivery.call_id, true)?
            .context("restored Program output")?;
        assert_eq!(restored_id, output_id);
        assert_program_window(&restarted, &target.thread_id, &restored_id).await?;
        assert!(updates.borrow().calls(&mut revision).is_empty());
        let reader = restarted
            .store
            .open_committed_history_reader(&target.thread_id)
            .await?;
        let resources = restarted
            .store
            .product()
            .session_resources(&target.thread_id)?;
        // The production reader resolves the committed event's receiptRef and reads its
        // original bytes from this member's resource store.
        let saved = pl_studio_storage::thread_writer::tool_task::read_by_call(
            &reader,
            &resources,
            &live_delivery.call_id,
        )
        .await;
        reader.close().await;
        let saved = saved?
            .and_then(|task| task.delivery)
            .context("committed Program result")?;
        assert_eq!(saved.output, live_delivery.output);
        assert!(
            restarted
                .acp()
                .close_session(reopened.target)
                .await?
                .local_complete
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = restarted.shutdown_runtime().await;
    after_restart?;
    assert!(shutdown?.state.is_stopped());
    Ok(())
}

fn program_output_id(
    calls: &[pl_studio_protocol::AcpHostToolCall],
    expected: &str,
    historical: bool,
) -> Result<Option<String>> {
    for call in calls {
        if let crate::WorkGroupMember::ToolCall {
            call_id,
            status,
            payload_json,
            ..
        } = &call.member
            && call_id == expected
            && status == "succeeded"
        {
            assert_eq!(call.historical, historical);
            let payload: serde_json::Value = serde_json::from_str(payload_json)?;
            let id = payload["outputRef"]["resourceId"]
                .as_str()
                .context("Program outputRef")?;
            return Ok(Some(id.to_owned()));
        }
    }
    Ok(None)
}

async fn assert_program_window(
    runtime: &crate::StudioRuntime,
    thread_id: &str,
    resource_id: &str,
) -> Result<()> {
    let page = runtime
        .read_resource_window(thread_id, resource_id, 0, 8192)
        .await
        .map_err(|error| anyhow::anyhow!("Program output window: {error:?}"))?;
    assert_eq!(page.offset, 0);
    assert!(page.eof);
    assert!(
        page.text
            .context("expected text output")?
            .contains("ACP original Program result")
    );
    Ok(())
}

#[tokio::test]
async fn known_open_failures_retry_the_promoted_manifest_after_restart() -> Result<()> {
    for (mode, rejected_rpc) in [
        ("initialize-rejected", false),
        ("first-open-rejected", true),
        ("auth", true),
    ] {
        let fixture = Fixture::new(mode).await?;
        let worktree = mode == "first-open-rejected";
        let workspace_mode = if worktree {
            init_local_git(&fixture)?;
            crate::ThreadWorkspaceMode::Worktree
        } else {
            crate::ThreadWorkspaceMode::Local
        };
        let draft = save_start_draft(&fixture, workspace_mode).await?;
        let request = draft_request(&fixture, &draft, "retry-known-open");
        let manifest = fixture
            .runtime
            .store
            .product()
            .paths()
            .session_paths(&fixture.workspace.id, draft.identity.thread_id.as_str())?
            .session_manifest();
        assert!(
            fixture
                .runtime
                .submit_session_draft(request.clone(), None)
                .await
                .is_err(),
            "{mode}"
        );
        assert!(
            matches!(
                fixture.runtime.read_draft_start(request.clone()).await?,
                Some(crate::DraftStartState::BackendRejected { .. })
            ),
            "{mode}"
        );
        assert!(
            fixture
                .runtime
                .workspaces
                .directory_state
                .directory_facts(draft.identity.thread_id.as_str())
                .is_none()
        );
        let first_manifest = std::fs::read(&manifest)?;
        let frozen: pl_studio_storage::session_layout::SessionManifest =
            toml::from_str(std::str::from_utf8(&first_manifest)?)?;
        let created = frozen.created_at;
        let worktree_file = if worktree {
            let sentinel = PathBuf::from(&frozen.workspace_path).join("edited-after-rejection.txt");
            std::fs::write(&sentinel, b"preserve user work")?;
            Some(sentinel)
        } else {
            None
        };
        fixture.runtime.shutdown_runtime().await?;
        timeout(Duration::from_secs(5), async {
            while crate::studio::ids::unix_seconds() <= created {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let restarted = restart_fixture(&fixture).await?;
        if mode == "auth" {
            restarted.accounts().start_acp_auth(StartAcpAuthRequest {
                operation_id: "check-before-retry".into(),
                account_id: "business-peer".into(),
                expected_connection_revision: fixture.revision,
                action: AcpAuthAction::Check,
            })?;
            let wait = |verified| {
                let runtime = restarted.clone();
                async move {
                    timeout(Duration::from_secs(15), async {
                        loop {
                            let account = runtime
                                .accounts()
                                .read_acp_auth_state()
                                .accounts
                                .into_iter()
                                .find(|account| account.account_id == "business-peer")
                                .context("ACP fixture account")?;
                            if if verified {
                                matches!(account.state, AcpAuthState::Verified { .. })
                            } else {
                                matches!(account.state, AcpAuthState::Required { .. })
                            } {
                                return Ok::<_, anyhow::Error>(account);
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    })
                    .await?
                }
            };
            let required = wait(false).await?;
            restarted
                .accounts()
                .continue_acp_auth(ContinueAcpAuthRequest {
                    operation_id: "login-before-retry".into(),
                    account_id: "business-peer".into(),
                    expected_connection_revision: required.connection_revision,
                    target_operation_id: required
                        .active_operation
                        .context("active login")?
                        .operation_id,
                    method_id: "login".into(),
                })?;
            wait(true).await?;
        }
        std::fs::write(fixture.home.path().join("mode"), "config")?;
        let result = restarted
            .submit_session_draft(request.clone(), None)
            .await?;
        assert!(
            matches!(&result, crate::DraftStartState::AcpSettled { target, .. }
            if target.thread_id == draft.identity.thread_id.as_str()
                && target.agent_id == draft.identity.agent_id.as_str()
                && target.session_id == draft.identity.session_id.as_str()),
            "{mode}: {result:?}"
        );
        assert_eq!(std::fs::read(&manifest)?, first_manifest, "{mode}");
        if let Some(sentinel) = worktree_file {
            assert_eq!(std::fs::read(sentinel)?, b"preserve user work");
        }
        assert_eq!(restarted.submit_session_draft(request, None).await?, result);
        assert_eq!(fixture.business_sessions()?.len(), 1, "{mode}");
        let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
        assert_eq!(
            calls.lines().filter(|line| *line == "session/new").count(),
            1 + usize::from(rejected_rpc),
            "{mode}"
        );
        assert_eq!(
            calls
                .lines()
                .filter(|line| *line == "session/prompt")
                .count(),
            1,
            "{mode}"
        );
        restarted.shutdown_runtime().await?;
    }
    Ok(())
}

#[tokio::test]
async fn changed_formal_defaults_expire_only_the_observed_account_snapshot() -> Result<()> {
    let fixture = Fixture::new("config").await?;
    let runtime = &fixture.runtime;
    let log = fixture.home.path().join("probe-calls");
    let read = || {
        runtime
            .accounts()
            .read_acp_initial_configuration("business-peer", fixture.revision, false)
    };
    let ready = || async {
        timeout(Duration::from_secs(15), async {
            loop {
                if let AcpConfigCacheState::Ready { snapshot } = read().await? {
                    return Ok::<_, anyhow::Error>(snapshot);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?
    };
    assert_eq!(ready().await?.config_options, ready().await?.config_options);
    let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
    let request = draft_request(&fixture, &draft, "same-formal-options");
    assert!(matches!(
        runtime.submit_session_draft(request, None).await?,
        crate::DraftStartState::AcpSettled { .. }
    ));
    assert!(matches!(read().await?, AcpConfigCacheState::Ready { .. }));
    let before = std::fs::read_to_string(&log)?;
    assert_eq!(
        before.lines().filter(|line| *line == "session/new").count(),
        1
    );

    std::fs::write(fixture.home.path().join("business-format"), "json")?;
    let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
    let request = draft_request(&fixture, &draft, "changed-formal-options");
    assert!(matches!(
        runtime.submit_session_draft(request, None).await?,
        crate::DraftStartState::AcpSettled { .. }
    ));
    std::fs::write(fixture.home.path().join("probe-format"), "json")?;
    let (a, b) = tokio::join!(ready(), ready());
    let snapshot = a?;
    assert_eq!(snapshot, b?);
    assert_eq!(
        serde_json::to_value(snapshot.config_options)?[0]["currentValue"],
        "json"
    );
    let calls = std::fs::read_to_string(log)?;
    assert_eq!(
        calls.lines().filter(|line| *line == "session/new").count(),
        2
    );
    let business = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    assert_eq!(
        business
            .lines()
            .filter(|line| *line == "session/set_config_option")
            .count(),
        0
    );
    assert_eq!(
        business
            .lines()
            .filter(|line| *line == "session/prompt")
            .count(),
        2
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn rejected_acp_start_can_be_reopened_without_losing_its_draft() -> Result<()> {
    for (workspace_mode, interrupt_reopen) in [
        (crate::ThreadWorkspaceMode::Local, false),
        (crate::ThreadWorkspaceMode::Local, true),
        (crate::ThreadWorkspaceMode::Worktree, false),
    ] {
        let fixture = Fixture::new("first-open-rejected").await?;
        let runtime = &fixture.runtime;
        if workspace_mode == crate::ThreadWorkspaceMode::Worktree {
            init_local_git(&fixture)?;
        }
        let draft = save_start_draft(&fixture, workspace_mode).await?;
        let draft = runtime
            .add_session_draft_attachments(
                draft.identity.thread_id,
                draft.revision,
                "reopen-attachment".into(),
                vec![crate::ComposerAttachmentSource::Bytes {
                    filename: "original.txt".into(),
                    bytes: b"preserved input".as_slice().into(),
                }],
            )
            .await?;
        let request = draft_request(&fixture, &draft, "rejected-open");
        assert!(
            runtime
                .submit_session_draft(request.clone(), None)
                .await
                .is_err()
        );
        assert!(matches!(
            runtime.read_draft_start(request.clone()).await?,
            Some(crate::DraftStartState::BackendRejected { .. })
        ));
        let sentinel = runtime
            .workspaces
            .worktrees
            .get(request.thread_id.as_str())
            .map(|lease| {
                let path = PathBuf::from(lease.path).join("keep.txt");
                std::fs::write(&path, b"dirty worktree").unwrap();
                path
            });
        runtime.shutdown_runtime().await?;
        let runtime = restart_fixture(&fixture).await?;
        let reopened = if interrupt_reopen {
            let paths = runtime.store.product().paths();
            let scope = paths.draft_scope_file_for_workspace(Some(&request.workspace_id))?;
            let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(&scope)?)?;
            value["reopening"] = true.into();
            value["reopenWorkspace"] = serde_json::to_value(
                runtime
                    .store
                    .workspace_identity(request.thread_id.as_str())
                    .await?,
            )?;
            pl_tool::workspace::write_file_atomically(&scope, &serde_json::to_vec(&value)?)?;
            let session = paths.session_paths(&request.workspace_id, request.thread_id.as_str())?;
            let source = paths.draft_session_dir(request.thread_id.as_str())?;
            pl_tool::workspace::move_owned_path(session.root(), &source)?;
            runtime.shutdown_runtime().await?;
            let reopened = restart_fixture(&fixture).await?;
            let draft = reopened
                .sessions()
                .get_or_create_session_draft_for_workspace(Some(request.workspace_id.clone()))
                .await?;
            reopened.shutdown_runtime().await?;
            draft
        } else {
            runtime
                .sessions()
                .reopen_session_draft(request.clone())
                .await?
        };
        let runtime = if interrupt_reopen {
            restart_fixture(&fixture).await?
        } else {
            runtime
        };
        assert_eq!(reopened.content, draft.content);
        assert!(reopened.active_start.is_none());
        assert_eq!(reopened.attachments.len(), 1);
        assert_eq!(
            runtime
                .sessions()
                .read_session_draft_attachment(
                    reopened.identity.thread_id.clone(),
                    reopened.attachments[0].id.clone()
                )
                .await?,
            b"preserved input"
        );
        if let Some(path) = sentinel {
            assert_eq!(std::fs::read(path)?, b"dirty worktree");
            assert_ne!(reopened.identity, draft.identity);
        } else {
            assert_eq!(reopened.identity, draft.identity);
            assert!(runtime.read_draft_start(request.clone()).await?.is_none());
        }
        let next_project = fixture.home.path().join("new-project");
        std::fs::create_dir(&next_project)?;
        let project = runtime.open_project(&next_project).await?;
        // A workspace-scoped draft forbids cross-workspace mutation via save_session_draft.
        let mut cross_workspace = reopened.content.clone();
        cross_workspace.workspace_id = Some(project.id.clone());
        let cross_err = runtime
            .sessions()
            .save_session_draft(
                reopened.identity.thread_id.clone(),
                reopened.revision,
                cross_workspace,
            )
            .await
            .expect_err("workspace-scoped reopened draft must reject cross-workspace mutation");
        assert_eq!(
            cross_err
                .downcast_ref::<crate::StudioError>()
                .map(|error| error.code),
            Some(crate::StudioErrorCode::Conflict)
        );
        // Editing within the same bound workspace succeeds and submits cleanly.
        let mut edited = reopened.content;
        edited.text.push_str(" (edited after reopen)");
        edited.workspace_mode = crate::ThreadWorkspaceMode::Local;
        let edited = runtime
            .sessions()
            .save_session_draft(reopened.identity.thread_id, reopened.revision, edited)
            .await?;
        std::fs::write(fixture.home.path().join("mode"), "normal")?;
        let request = draft_request(&fixture, &edited, "edited-open");
        let crate::DraftStartState::AcpSettled { target, .. } =
            runtime.submit_session_draft(request, None).await?
        else {
            anyhow::bail!("the edited draft did not submit");
        };
        assert_eq!(target.thread_id, edited.identity.thread_id.as_str());
        let sessions = fixture.business_sessions()?;
        let opened = sessions.last().context("actual ACP session/new")?;
        assert_eq!(opened["cwd"], fixture.workspace.path);
        runtime.shutdown_runtime().await?;
    }
    Ok(())
}

#[tokio::test]
async fn first_open_with_lost_reply_is_never_replayed_even_after_restart() -> Result<()> {
    let _diagnostics = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_test_writer()
            .without_time()
            .finish(),
    );
    let fixture = Fixture::new("first-open-reply-lost").await?;
    let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
    let request = draft_request(&fixture, &draft, "lost-open-reply");
    let first = fixture
        .runtime
        .submit_session_draft(request.clone(), None)
        .await;
    assert!(first.is_err());
    assert_eq!(
        fixture.runtime.read_draft_start(request.clone()).await?,
        Some(crate::DraftStartState::BackendOpening)
    );
    assert_eq!(fixture.business_sessions()?.len(), 1);
    fixture
        .runtime
        .shutdown_runtime()
        .await
        .context("shutdown after the first ACP open lost its reply")?;

    let restarted = crate::StudioRuntime::initialize(crate::StudioRuntimeOptions {
        studio_home: Some(fixture.home.path().join("studio")),
        host: crate::StudioHostKind::Test,
        host_mcp_source: crate::HostMcpSource::External,
        ..crate::StudioRuntimeOptions::desktop()
    })
    .await?;
    let original = restarted
        .sessions()
        .get_or_create_session_draft_for_workspace(Some(fixture.workspace.id.clone()))
        .await?;
    assert_eq!(original.identity, draft.identity);
    assert_eq!(original.content.text, draft.content.text);
    assert_eq!(original.active_start.as_ref(), Some(&request));
    assert!(
        restarted
            .sessions()
            .reopen_session_draft(request.clone())
            .await
            .is_err()
    );
    assert_eq!(
        restarted
            .submit_session_draft(request.clone(), None)
            .await?,
        crate::DraftStartState::BackendOpening
    );
    assert_eq!(fixture.business_sessions()?.len(), 1);
    let business_calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    assert_eq!(
        business_calls
            .lines()
            .filter(|line| *line == "session/prompt")
            .count(),
        0
    );
    restarted
        .sessions()
        .discard_session_draft(draft.identity.thread_id, draft.revision)
        .await?;
    assert_ne!(
        restarted
            .sessions()
            .get_or_create_session_draft()
            .await?
            .identity,
        original.identity
    );
    restarted
        .shutdown_runtime()
        .await
        .context("shutdown after reopening the saved ACP draft")?;
    Ok(())
}

#[tokio::test]
async fn concurrent_direct_rejection_is_shared_until_explicit_retry() -> Result<()> {
    let fixture = Fixture::new("held-open-rejection").await?;
    let runtime = &fixture.runtime;
    let limit = Duration::from_secs(10);
    let keep_failure = |result: Result<()>, cleanup: Result<()>| match (result, cleanup) {
        (Err(error), Err(cleanup)) => {
            Err(error.context(format!("additional failure: {cleanup:#}")))
        }
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    };
    let request = |text: &str| crate::StudioStartAcpThreadRequest {
        workspace_id: fixture.workspace.id.clone(),
        account_id: "business-peer".into(),
        expected_connection_revision: fixture.revision,
        input: crate::StudioPromptInput {
            session_references: Vec::new(),
            input_id: "duplicate-open".into(),
            text: text.into(),
            attachments: Vec::new(),
        },
        config: Vec::new(),
        cancellation: Default::default(),
    };
    let mut owner = {
        let runtime = runtime.clone();
        let request = request("same input");
        tokio::spawn(async move { runtime.start_acp_thread(request).await })
    };
    let opening = fixture.home.path().join("opening");
    let mut duplicate = Box::pin(runtime.start_acp_thread(request("same input")));
    let held: Result<()> = async {
        timeout(limit, async {
            while !opening.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .context("peer did not receive the first session/new")?;

        // The duplicate can yield during admission while holding the lifecycle lock.
        // Keep polling it until the competing request returns or times out.
        let conflict = tokio::select! {
            biased;
            result = &mut duplicate => anyhow::bail!("duplicate completed before rejection: {result:?}"),
            result = timeout(limit, runtime.start_acp_thread(request("different input"))) => {
                result.context("changed input did not resolve while the first open was held")?
            }
        };
        let conflict = conflict
            .err()
            .context("changed input cannot join the running attempt")?;
        anyhow::ensure!(
            conflict
                .downcast_ref::<crate::StudioError>()
                .map(|error| error.code)
                == Some(crate::StudioErrorCode::Conflict),
            "expected Conflict from changed input, got {conflict:#}"
        );
        Ok(())
    }
    .await;

    // Unblock the peer even if opening, early-completion detection or conflict
    // failed. In particular, a failure to switch modes must not skip the release.
    let mode = std::fs::write(fixture.home.path().join("mode"), "normal")
        .context("switch the peer out of held-rejection mode");
    let release = std::fs::write(fixture.home.path().join("release-rejection"), b"release")
        .context("release the held ACP peer");
    let released = keep_failure(keep_failure(held, mode), release);

    let (joined, duplicate) = if released.is_ok() {
        let (joined, duplicate) =
            tokio::join!(timeout(limit, &mut owner), timeout(limit, duplicate));
        (joined, Some(duplicate))
    } else {
        // An early result must not be repolled; a pending duplicate may hold admission.
        drop(duplicate);
        (timeout(limit, &mut owner).await, None)
    };
    let first = match joined {
        Ok(joined) => joined.context("join the original ACP request task"),
        Err(elapsed) => {
            // Abort only the test's caller task, not the runtime's publication worker.
            owner.abort();
            let error = anyhow::Error::new(elapsed).context("original ACP request timed out");
            Err(match timeout(limit, &mut owner).await {
                Ok(Ok(_)) => error,
                Ok(Err(join_error)) if join_error.is_cancelled() => error,
                Ok(Err(join_error)) => error.context(format!("joining after abort: {join_error}")),
                Err(_) => error.context("joining the original ACP request after abort timed out"),
            })
        }
    };

    let verified: Result<()> = async {
        let first = match (released, first) {
            (Ok(()), Ok(first)) => first,
            (Err(error), Err(join)) => {
                return Err(error.context(format!("additional failure: {join:#}")));
            }
            (Err(error), Ok(_)) | (Ok(()), Err(error)) => return Err(error),
        };
        let first = first.err().context("expected first known rejection")?;
        let first = first
            .downcast_ref::<AcpBusinessFailure>()
            .context("the original request must return a known ACP rejection")?;
        let duplicate = duplicate
            .context("the duplicate request was not driven after release")?
            .context("duplicate ACP request timed out after release")?
            .err()
            .context("expected the duplicate to share the rejection")?;
        anyhow::ensure!(
            duplicate.downcast_ref::<AcpBusinessFailure>() == Some(first),
            "duplicate did not share the original rejection: {duplicate:#}; original: {first:?}"
        );
        let log = fixture.home.path().join("business-calls");
        let count_calls = || -> Result<(usize, usize)> {
            let calls = std::fs::read_to_string(&log)?;
            Ok((
                calls.lines().filter(|line| *line == "session/new").count(),
                calls
                    .lines()
                    .filter(|line| *line == "session/prompt")
                    .count(),
            ))
        };
        let before = count_calls()?;
        anyhow::ensure!(
            before == (1, 0),
            "expected session/new=1 and session/prompt=0, got {before:?}"
        );
        let retry = timeout(limit, runtime.start_acp_thread(request("same input")))
            .await
            .context("explicit ACP retry timed out")??;
        let crate::DraftStartState::AcpSettled { target, receipt } = retry else {
            anyhow::bail!("expected ACP retry to settle, got {retry:?}");
        };
        wait_for_first_prompt(runtime, &target, &receipt).await?;
        let after = count_calls()?;
        anyhow::ensure!(
            after == (2, 1),
            "expected session/new=2 and session/prompt=1, got {after:?}"
        );
        Ok(())
    }
    .await;
    let shutdown = timeout(limit, runtime.shutdown_runtime())
        .await
        .context("strict shutdown of the ACP fixture timed out")
        .and_then(|outcome| outcome.context("strict shutdown of the ACP fixture failed"))
        .map(|_snapshot| ());
    keep_failure(verified, shutdown)
}

#[tokio::test]
async fn acp_cancellation_after_promotion_is_an_editable_known_failure() -> Result<()> {
    let fixture = Fixture::new("normal").await?;
    let runtime = &fixture.runtime;
    let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
    let draft = runtime
        .add_session_draft_attachments(
            draft.identity.thread_id,
            draft.revision,
            "cancel-attachment".into(),
            vec![crate::ComposerAttachmentSource::Bytes {
                filename: "original.txt".into(),
                bytes: b"retain it".as_slice().into(),
            }],
        )
        .await?;
    let request = draft_request(&fixture, &draft, "cancel-before-open");
    let observer = {
        let runtime = runtime.clone();
        let request = request.clone();
        std::sync::Arc::new(move |progress: crate::ThreadPreparationProgress| {
            if progress.stage == crate::ThreadPreparationStage::InitializingSession {
                assert!(runtime.cancel_session_draft_start(&request));
            }
        })
    };
    assert!(
        runtime
            .submit_session_draft(request.clone(), Some(observer))
            .await
            .is_err()
    );
    assert!(matches!(
        runtime.read_draft_start(request.clone()).await?,
        Some(crate::DraftStartState::BackendRejected { .. })
    ));
    assert!(!fixture.home.path().join("business-calls").exists());
    let reopened = runtime.sessions().reopen_session_draft(request).await?;
    assert_eq!(reopened.identity, draft.identity);
    assert_eq!(reopened.content, draft.content);
    assert_eq!(reopened.attachments, draft.attachments);
    assert_eq!(
        runtime
            .sessions()
            .read_session_draft_attachment(
                reopened.identity.thread_id,
                reopened.attachments[0].id.clone()
            )
            .await?,
        b"retain it"
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn blocked_direct_acp_open_does_not_hold_desktop_draft_or_other_root() -> Result<()> {
    let fixture = Fixture::new("load-hold").await?;
    let runtime = &fixture.runtime;
    let cancellation = tokio_util::sync::CancellationToken::new();
    let make_request = |cancellation| crate::StudioStartAcpThreadRequest {
        workspace_id: fixture.workspace.id.clone(),
        account_id: "business-peer".into(),
        expected_connection_revision: fixture.revision,
        input: crate::StudioPromptInput {
            session_references: Vec::new(),
            input_id: "blocked-direct".into(),
            text: "blocked".into(),
            attachments: Vec::new(),
        },
        config: Vec::new(),
        cancellation,
    };
    let launch = |request| {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.start_acp_thread(request).await })
    };
    let start = launch(make_request(cancellation.clone()));
    let opening = fixture.home.path().join("opening");
    timeout(Duration::from_secs(10), async {
        while !opening.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    let duplicate = launch(make_request(Default::default()));
    let progress = timeout(Duration::from_secs(3), async {
        let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
        assert!(draft.active_start.is_none());
        let second = crate::StudioStartAcpThreadRequest {
            workspace_id: fixture.workspace.id.clone(),
            account_id: "invalid-second-account".into(),
            expected_connection_revision: 1,
            input: crate::StudioPromptInput {
                session_references: Vec::new(),
                input_id: "second-direct".into(),
                text: "independent".into(),
                attachments: Vec::new(),
            },
            config: Vec::new(),
            cancellation: Default::default(),
        };
        assert!(runtime.start_acp_thread(second).await.is_err());
        Ok::<_, anyhow::Error>(())
    })
    .await;
    cancellation.cancel();
    std::fs::write(fixture.home.path().join("release"), "released")?;
    let _outcome = timeout(Duration::from_secs(15), start).await??;
    let _duplicate_outcome = timeout(Duration::from_secs(15), duplicate).await??;
    let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    assert_eq!(
        calls
            .lines()
            .filter(|method| *method == "session/new")
            .count(),
        1
    );
    progress??;
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn direct_acp_start_leaves_the_desktop_draft_and_does_not_replay_unknown_open() -> Result<()>
{
    let fixture = Fixture::new("first-open-reply-lost").await?;
    let request = || crate::StudioStartAcpThreadRequest {
        workspace_id: fixture.workspace.id.clone(),
        account_id: "business-peer".into(),
        expected_connection_revision: fixture.revision,
        input: crate::StudioPromptInput {
            session_references: Vec::new(),
            input_id: "direct-acp-open-without-reply".into(),
            text: "direct first input".into(),
            attachments: Vec::new(),
        },
        config: vec![("format".into(), "json".into())],
        cancellation: Default::default(),
    };
    let draft = fixture
        .runtime
        .sessions()
        .get_or_create_session_draft()
        .await?;
    assert!(fixture.runtime.start_acp_thread(request()).await.is_err());
    assert_eq!(
        fixture
            .runtime
            .sessions()
            .get_or_create_session_draft()
            .await?,
        draft
    );
    fixture.runtime.shutdown_runtime().await?;
    let runtime = restart_fixture(&fixture).await?;
    std::fs::write(fixture.home.path().join("mode"), "config")?;
    assert_eq!(
        runtime.start_acp_thread(request()).await?,
        crate::DraftStartState::BackendOpening
    );
    assert_eq!(
        runtime.sessions().get_or_create_session_draft().await?,
        draft
    );
    let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    assert_eq!(
        calls.lines().filter(|line| *line == "session/new").count(),
        1
    );
    assert!(!calls.lines().any(|line| line == "session/prompt"));
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn draft_attachments_survive_restart_and_explicit_discard_only_unlinks_owned_files()
-> Result<()> {
    let fixture = Fixture::new("normal").await?;
    let runtime = &fixture.runtime;
    let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Local).await?;
    let external = fixture.home.path().join("original.txt");
    std::fs::write(&external, b"portable contents")?;
    let draft = runtime
        .add_session_draft_attachments(
            draft.identity.thread_id.clone(),
            draft.revision,
            "attach-draft-original".into(),
            vec![crate::ComposerAttachmentSource::LocalFile {
                path: external.clone(),
                security_bookmark: None,
            }],
        )
        .await?;
    let source = runtime
        .store
        .product()
        .paths()
        .draft_session_dir(draft.identity.thread_id.as_str())?;
    runtime.shutdown_runtime().await?;
    let restarted = crate::StudioRuntime::initialize(crate::StudioRuntimeOptions {
        studio_home: Some(fixture.home.path().join("studio")),
        host: crate::StudioHostKind::Test,
        host_mcp_source: crate::HostMcpSource::External,
        ..crate::StudioRuntimeOptions::desktop()
    })
    .await?;
    let recovered = restarted
        .sessions()
        .get_or_create_session_draft_for_workspace(Some(fixture.workspace.id.clone()))
        .await?;
    assert_eq!(recovered.identity, draft.identity);
    assert_eq!(recovered.content, draft.content);
    assert_eq!(recovered.attachments, draft.attachments);
    let attachment = recovered
        .attachments
        .first()
        .context("persistent attachment")?;
    let bytes = restarted
        .sessions()
        .read_session_draft_attachment(recovered.identity.thread_id.clone(), attachment.id.clone())
        .await?;
    assert_eq!(bytes, b"portable contents");
    restarted
        .sessions()
        .discard_session_draft(recovered.identity.thread_id, recovered.revision)
        .await?;
    assert!(!source.exists());
    assert_eq!(std::fs::read(external)?, b"portable contents");
    restarted.shutdown_runtime().await?;
    Ok(())
}

fn init_local_git(fixture: &Fixture) -> Result<()> {
    for args in [
        vec!["init", "--quiet"],
        vec![
            "-c",
            "user.name=ACP fixture",
            "-c",
            "user.email=acp@example.invalid",
            "commit",
            "--allow-empty",
            "--quiet",
            "-m",
            "fixture",
        ],
    ] {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&fixture.workspace.path)
            .args(args)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

#[tokio::test]
async fn draft_worktree_is_prepared_at_first_input_and_recovered_after_restart() -> Result<()> {
    let fixture = Fixture::new("config").await?;
    init_local_git(&fixture)?;
    let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Worktree).await?;
    let draft = fixture
        .runtime
        .add_session_draft_attachments(
            draft.identity.thread_id.clone(),
            draft.revision,
            "attach-before-promotion".into(),
            vec![crate::ComposerAttachmentSource::Bytes {
                filename: "first.txt".into(),
                bytes: std::sync::Arc::from(b"attached on first input".as_slice()),
            }],
        )
        .await?;
    let attachment_id = draft.attachments[0].id.clone();
    let id = draft.identity.thread_id.clone();
    let source = fixture
        .runtime
        .store
        .product()
        .paths()
        .draft_session_dir(id.as_str())?;
    use std::os::unix::fs::MetadataExt;
    let original_inode = source.metadata()?.ino();
    assert!(source.is_dir());
    assert!(
        fixture
            .runtime
            .workspaces
            .worktrees
            .get(id.as_str())
            .is_none()
    );
    assert!(!fixture.home.path().join("sessions").exists());
    let request = draft_request(&fixture, &draft, "first-accepted-worktree");
    let (state, concurrent_receipt) = tokio::try_join!(
        fixture.runtime.submit_session_draft(request.clone(), None),
        fixture.runtime.submit_session_draft(request.clone(), None),
    )?;
    assert_eq!(concurrent_receipt, state);
    let crate::DraftStartState::AcpSettled {
        target: original,
        receipt,
    } = state.clone()
    else {
        anyhow::bail!("unexpected first input result {state:?}");
    };
    assert_eq!(receipt.operation_id, request.operation_id);
    assert_eq!(original.thread_id, id.as_str());
    assert_eq!(original.agent_id, draft.identity.agent_id.as_str());
    assert_eq!(original.session_id, draft.identity.session_id.as_str());
    assert!(!source.exists());
    let formal = fixture
        .runtime
        .store
        .product()
        .paths()
        .session_paths(&fixture.workspace.id, id.as_str())?;
    assert_eq!(formal.root().metadata()?.ino(), original_inode);
    assert_eq!(
        fixture
            .runtime
            .sessions()
            .read_session_draft_attachment(id.clone(), attachment_id.clone())
            .await?,
        b"attached on first input"
    );
    assert_eq!(
        fixture
            .runtime
            .submit_session_draft(request.clone(), None)
            .await?,
        state
    );
    let journal_path = formal.root().join("first-input.json");
    let lose_journal_receipt = || -> Result<()> {
        let mut journal: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&journal_path)?)?;
        journal["state"] = serde_json::to_value(crate::DraftStartState::InputDispatching)?;
        std::fs::write(&journal_path, serde_json::to_vec(&journal)?)?;
        Ok(())
    };
    lose_journal_receipt()?;
    assert_eq!(
        fixture
            .runtime
            .submit_session_draft(request.clone(), None)
            .await?,
        state
    );
    let conflicting_revision = crate::DraftStartRequest {
        expected_revision: request.expected_revision + 1,
        ..request.clone()
    };
    assert_eq!(
        fixture
            .runtime
            .submit_session_draft(conflicting_revision, None)
            .await
            .expect_err("the frozen revision is part of the receipt identity")
            .downcast_ref::<crate::StudioError>()
            .map(|error| error.code),
        Some(crate::StudioErrorCode::Conflict)
    );
    assert_eq!(fixture.business_sessions()?.len(), 1);
    let committed_lease = fixture
        .runtime
        .workspaces
        .worktrees
        .get(&original.thread_id)
        .context("committed worktree lease")?;
    let (_, member) = fixture
        .runtime
        .workspaces
        .directory_state
        .directory_facts(&original.thread_id)
        .context("committed ACP member")?;
    let crate::AgentBackend::Acp { reference } = member.backend else {
        anyhow::bail!("worktree draft must publish the ACP reference");
    };
    assert_eq!(reference.cwd, committed_lease.path);
    let calls_path = fixture.home.path().join("business-calls");
    let before_exit = std::fs::read_to_string(&calls_path)?;
    assert_eq!(
        before_exit
            .lines()
            .filter(|line| *line == "session/new")
            .count(),
        1
    );
    assert_eq!(
        before_exit
            .lines()
            .filter(|line| *line == "session/prompt")
            .count(),
        1
    );
    let pid = fixture.pid("pid")?;
    let started = pl_provider_fixture::proc_start_ticks(pid).context("original ACP process")?;
    let report = fixture
        .runtime
        .shutdown_runtime_for_exit(28_000, Vec::new())
        .await;
    assert!(report.is_clean(), "{report:?}");
    wait_original_processes_reaped(
        &[(pid, started)],
        tokio::time::Instant::now() + Duration::from_secs(5),
    )
    .await?;
    let after_exit = std::fs::read_to_string(&calls_path)?;
    assert_eq!(
        after_exit.strip_prefix(&before_exit),
        Some("session/close\n")
    );
    assert!(std::path::Path::new(&committed_lease.path).is_dir());

    lose_journal_receipt()?;
    std::fs::write(fixture.home.path().join("mode"), "resume-only")?;
    let restarted = crate::StudioRuntime::initialize(crate::StudioRuntimeOptions {
        studio_home: Some(fixture.home.path().join("studio")),
        host: crate::StudioHostKind::Test,
        host_mcp_source: crate::HostMcpSource::External,
        ..crate::StudioRuntimeOptions::desktop()
    })
    .await?;
    assert!(matches!(
        restarted.submit_session_draft(request, None).await?,
        crate::DraftStartState::InputDispatching
    ));
    assert_eq!(std::fs::read_to_string(&calls_path)?, after_exit);
    assert_eq!(
        restarted
            .sessions()
            .read_session_draft_attachment(id.clone(), attachment_id)
            .await?,
        b"attached on first input",
    );
    let mut recovered = restarted
        .acp()
        .open_session(OpenAcpSessionRequest {
            account_id: reference.account_id.clone(),
            expected_connection_revision: fixture.revision,
            workspace_id: fixture.workspace.id.clone(),
            thread_id: Some(original.thread_id.clone()),
            intent: AcpOpenIntent::Recover {
                session_id: reference.acp_session_id.clone(),
            },
        })
        .await?;
    let target = recovered.target.clone();
    assert_eq!(target.thread_id, original.thread_id);
    assert_eq!(target.session_id, original.session_id);
    assert_eq!(target.agent_id, original.agent_id);
    assert_ne!(target.instance, original.instance);
    let observer = recovered
        .observation
        .as_mut()
        .context("recovery observation")?;
    let first = timeout(Duration::from_secs(15), observer.recv()).await?;
    assert!(
        matches!(first, Some(AcpSessionEvent::Initialized { capabilities, .. })
        if !capabilities.load_session && capabilities.session_capabilities.resume.is_some())
    );
    Fixture::ready(&mut recovered).await?;
    drop(recovered.observation.take());
    let reattached = restarted
        .acp()
        .open_session(OpenAcpSessionRequest {
            account_id: reference.account_id,
            expected_connection_revision: fixture.revision,
            workspace_id: fixture.workspace.id.clone(),
            thread_id: Some(original.thread_id.clone()),
            intent: AcpOpenIntent::Recover {
                session_id: reference.acp_session_id.clone(),
            },
        })
        .await?;
    assert_eq!(reattached.target, target);
    assert!(reattached.observation.is_some());
    assert!(
        reattached.history_incomplete,
        "actual Resume still lacks history"
    );
    let after_reopen = std::fs::read_to_string(&calls_path)?;
    assert_eq!(
        after_reopen.strip_prefix(&after_exit),
        Some("session/resume\n")
    );
    let business_sessions = fixture.business_sessions()?;
    let restored = business_sessions.last().context("Resume request")?;
    assert_eq!(restored["cwd"], committed_lease.path);
    assert_eq!(restored["id"], reference.acp_session_id);
    restarted.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an explicitly provisioned disposable SSH Git project"]
async fn first_draft_input_uses_the_target_workspace_on_local_and_ssh_projects() -> Result<()> {
    let fixture = Fixture::new("config").await?;
    let home = fixture.home.path().join("studio");
    fixture.runtime.shutdown_runtime().await?;
    let _provider = crate::studio::runtime::thread_service::test_support::configure(&home).await?;
    let configuration = std::env::var_os("ANYWORK_DRAFT_TEST_SSH_CONFIG")
        .context("supply a dedicated SSH config")?;
    let helpers = std::env::var_os("ANYWORK_DRAFT_TEST_REMOTE_HELPERS")
        .context("supply the packaged remote helpers")?;
    let remote_path = std::env::var("ANYWORK_DRAFT_TEST_REMOTE_PROJECT")?;
    let remote_path_name = std::path::Path::new(&remote_path);
    anyhow::ensure!(
        remote_path_name.is_absolute()
            && remote_path_name
                .file_name()
                .is_some_and(|name| { name.to_string_lossy().starts_with("anywork-draft-") }),
        "the SSH project must be a dedicated anywork-draft-* Git fixture"
    );
    for arguments in [
        vec!["init", "--quiet"],
        vec![
            "-c",
            "user.name=Draft",
            "-c",
            "user.email=draft@example.invalid",
            "commit",
            "--allow-empty",
            "--quiet",
            "-m",
            "fixture",
        ],
    ] {
        let status = std::process::Command::new("git")
            .current_dir(&fixture.workspace.path)
            .args(arguments)
            .status()?;
        anyhow::ensure!(status.success(), "prepare local Git fixture");
    }
    let runtime = crate::StudioRuntime::initialize(crate::StudioRuntimeOptions {
        studio_home: Some(home),
        host: crate::StudioHostKind::Test,
        helper_source: crate::RemoteHelperSource::Bundled(helpers.into()),
        ssh_config: Some(crate::SshConfigFile::at(configuration)),
        ..crate::StudioRuntimeOptions::desktop()
    })
    .await?;
    let result = async {
        let remote = runtime
            .ssh()
            .open_remote_project("anywork-709-loopback", remote_path)
            .await?;
        let revision = runtime
            .accounts()
            .read_acp_auth_state()
            .accounts
            .into_iter()
            .find(|account| account.account_id == "business-peer")
            .context("fixture ACP account")?
            .connection_revision;
        for project in [&fixture.workspace, &remote] {
            for mode in [
                crate::ThreadWorkspaceMode::Local,
                crate::ThreadWorkspaceMode::Worktree,
            ] {
                for acp in [false, true] {
                    let draft = runtime.sessions().get_or_create_session_draft().await?;
                    let draft = runtime
                        .sessions()
                        .save_session_draft(
                            draft.identity.thread_id.clone(),
                            draft.revision,
                            crate::SessionDraftContent {
                                workspace_id: Some(project.id.clone()),
                                workspace_mode: mode,
                                text: "first workspace input".into(),
                                backend: if acp {
                                    crate::DraftBackend::Acp {
                                        account_id: "business-peer".into(),
                                        expected_connection_revision: revision,
                                        selections: Vec::new(),
                                        legacy_mode: None,
                                    }
                                } else {
                                    crate::DraftBackend::Native {
                                        route: Some(crate::NewThreadModelRoute {
                                            account_id: "standalone-fixture".into(),
                                            model_id: "standalone-model".into(),
                                            effort: None,
                                        }),
                                        service_tier: None,
                                    }
                                },
                                ..Default::default()
                            },
                        )
                        .await?;
                    let thread = draft.identity.thread_id.as_str();
                    let events = &runtime.workspaces.directory_state;
                    let worktrees = &runtime.workspaces.worktrees;
                    assert!(events.directory_facts(thread).is_none());
                    assert!(worktrees.get(thread).is_none());
                    let state = runtime
                        .submit_session_draft(
                            crate::DraftStartRequest {
                                thread_id: draft.identity.thread_id.clone(),
                                workspace_id: project.id.clone(),
                                expected_revision: draft.revision,
                                operation_id: format!("workspace-{thread}"),
                            },
                            None,
                        )
                        .await?;
                    let (session, agent) =
                        events.directory_facts(thread).context("published member")?;
                    assert_eq!(session.workspace_mode, mode);
                    assert_eq!(session.session_id, draft.identity.session_id.as_str());
                    assert_eq!(agent.agent_id, draft.identity.agent_id.as_str());
                    if mode == crate::ThreadWorkspaceMode::Worktree {
                        let lease = worktrees.get(thread).context("worktree lease")?;
                        assert_eq!(session.workspace_path, lease.path);
                        assert_ne!(session.workspace_path, project.path);
                    } else {
                        assert_eq!(session.workspace_path, project.path);
                        assert!(worktrees.get(thread).is_none());
                    }
                    match (state, agent.backend) {
                        (
                            crate::DraftStartState::Settled { .. },
                            crate::AgentBackend::Native { .. },
                        ) if !acp => {}
                        (
                            crate::DraftStartState::AcpSettled { .. },
                            crate::AgentBackend::Acp { reference },
                        ) if acp => {
                            let business = fixture.business_sessions()?;
                            assert_eq!(
                                business.last().context("business session/new")?["cwd"],
                                reference.cwd
                            );
                            if project.ssh_alias.is_some() {
                                assert_ne!(reference.cwd, session.workspace_path);
                                assert!(std::path::Path::new(&reference.cwd).ends_with("acp-cwd"));
                            } else {
                                assert_eq!(reference.cwd, session.workspace_path);
                            }
                        }
                        (other, backend) => {
                            anyhow::bail!("unexpected result: {other:?}, {backend:?}")
                        }
                    }
                }
            }
        }
        // Observe automatic bundle replacement without submitting more input or opening a UI.
        let record = runtime
            .create_thread(&remote.id, "SSH catalog reconnect")
            .await?;
        let owner = runtime.ensure_thread_owner(&record.id).await?;
        let mut updates = owner.subscribe();
        let binding = || {
            runtime
                .session_commands
                .thread_factory
                .binding_snapshot(&record.id)
                .context("native tool binding")
        };
        let alias = remote.ssh_alias.as_deref().context("SSH workspace alias")?;
        let mut executor = binding()?
            .remote
            .context("initial remote binding")?
            .execution
            .executor()
            .id();
        for _ in 0..2 {
            runtime
                .workspaces
                .ssh_manager
                .disconnect_server(alias)
                .await?;
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                while updates.next().await.is_some() {
                    if binding()?.workspace_unavailable {
                        return Ok(());
                    }
                }
                anyhow::bail!("Native owner closed before the unavailable binding was installed")
            })
            .await
            .with_context(|| {
                format!(
                    "waiting for offline tool bundle: {:?}",
                    runtime.read_recovery_state()
                )
            })??;

            runtime.workspaces.ssh_manager.connect_server(alias).await?;
            let mut current = runtime
                .workspaces
                .ssh_manager
                .subscribe_executor(alias)
                .await;
            let next = (*current.borrow_and_update()).context("reconnected executor")?;
            assert_ne!(next, executor);
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                while updates.next().await.is_some() {
                    let installed = binding()?;
                    if !installed.workspace_unavailable
                        && installed
                            .remote
                            .is_some_and(|remote| remote.execution.executor().id() == next)
                    {
                        return Ok(());
                    }
                }
                anyhow::bail!("Native owner closed before the replacement binding was installed")
            })
            .await
            .with_context(|| {
                format!(
                    "waiting for bundle on executor {next}: {:?}",
                    runtime.read_recovery_state()
                )
            })??;
            executor = next;
        }

        let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
        assert_eq!(
            calls.lines().filter(|line| *line == "session/new").count(),
            4
        );
        assert_eq!(
            calls
                .lines()
                .filter(|line| *line == "session/prompt")
                .count(),
            4
        );
        assert!(
            !calls
                .lines()
                .any(|line| line == "session/set_config_option")
        );
        std::fs::write(fixture.home.path().join("mode"), "first-open-rejected")?;
        let draft = runtime.sessions().get_or_create_session_draft().await?;
        let draft = runtime
            .sessions()
            .save_session_draft(
                draft.identity.thread_id,
                draft.revision,
                crate::SessionDraftContent {
                    workspace_id: Some(remote.id.clone()),
                    text: "remote first input".into(),
                    backend: crate::DraftBackend::Acp {
                        account_id: "business-peer".into(),
                        expected_connection_revision: revision,
                        selections: Vec::new(),
                        legacy_mode: None,
                    },
                    ..Default::default()
                },
            )
            .await?;
        let draft = runtime
            .add_session_draft_attachments(
                draft.identity.thread_id,
                draft.revision,
                "remote-reopen-attachment".into(),
                vec![crate::ComposerAttachmentSource::Bytes {
                    filename: "keep.txt".into(),
                    bytes: b"preserve remote draft attachment".as_slice().into(),
                }],
            )
            .await?;
        let mut request = draft_request(&fixture, &draft, "remote-explicit-rejection");
        request.workspace_id = remote.id.clone();
        assert!(
            runtime
                .submit_session_draft(request.clone(), None)
                .await
                .is_err()
        );
        let saved_binding = runtime
            .store
            .workspace_identity(request.thread_id.as_str())
            .await?
            .context("physical SSH workspace identity")?;
        assert!(matches!(
            saved_binding.endpoint,
            crate::studio::worktree::worktree_lease::WorkspaceEndpoint::Ssh { .. }
        ));
        let reopened = runtime.sessions().reopen_session_draft(request).await?;
        assert_eq!(reopened.identity, draft.identity);
        assert_eq!(reopened.content, draft.content);
        assert_eq!(
            runtime
                .sessions()
                .read_session_draft_attachment(
                    reopened.identity.thread_id.clone(),
                    reopened.attachments[0].id.clone()
                )
                .await?,
            b"preserve remote draft attachment"
        );
        assert!(
            runtime
                .store
                .workspace_identity(reopened.identity.thread_id.as_str())
                .await?
                .is_none()
        );
        let mut content = reopened.content;
        content.workspace_id = Some(fixture.workspace.id.clone());
        let edited = runtime
            .sessions()
            .save_session_draft(reopened.identity.thread_id, reopened.revision, content)
            .await?;
        std::fs::write(fixture.home.path().join("mode"), "config")?;
        let result = runtime
            .submit_session_draft(
                draft_request(&fixture, &edited, "remote-reopened-on-local"),
                None,
            )
            .await?;
        let crate::DraftStartState::AcpSettled { target, .. } = result else {
            anyhow::bail!("reopened SSH draft did not send on the new project");
        };
        assert_eq!(target.thread_id, draft.identity.thread_id.as_str());
        let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
        assert_eq!(
            calls.lines().filter(|line| *line == "session/new").count(),
            6
        );
        assert_eq!(
            calls
                .lines()
                .filter(|line| *line == "session/prompt")
                .count(),
            5
        );
        Ok(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn factory_stream_publication_prompt_and_real_reclamation() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    assert!(
        fixture
            .runtime
            .acp()
            .submit_composer(
                crate::AcpSessionTarget {
                    session_id: "missing".into(),
                    agent_id: "missing".into(),
                    thread_id: "missing".into(),
                    instance: 0,
                },
                "missing-composer-operation".into(),
                "hello".into(),
                vec![],
            )
            .await
            .is_err()
    );
    assert!(!fixture.home.path().join("pid").exists());
    let mut open = fixture
        .open_intent(AcpOpenIntent::Load {
            session_id: "remote-one".into(),
        })
        .await?;
    let observer = open.observation.as_mut().unwrap();
    let first = timeout(Duration::from_secs(15), observer.recv()).await?;
    assert!(
        matches!(first.as_ref(), Some(AcpSessionEvent::Initialized { capabilities, .. })
            if capabilities.prompt_capabilities == pl_acp::session::schema::PromptCapabilities::default()),
        "initialize must precede replay: {first:?}"
    );
    let first = timeout(Duration::from_secs(15), observer.recv()).await?;
    assert!(
        matches!(first, Some(AcpSessionEvent::EntryPage { ref changes })
            if matches!(changes.as_slice(), [AcpEntryChange::Message {
                index: 0, part: 0, kind: AcpEntryKind::Text, operation_id: None, chunks
            }] if chunks.len() == 1)),
        "history must precede Ready: {first:?}"
    );
    Fixture::ready(&mut open).await?;
    let target = open.target.clone();
    assert_ne!(target.session_id, target.agent_id);
    assert_ne!(target.agent_id, target.thread_id);
    let owner = fixture
        .runtime
        .session_commands
        .domain
        .table()
        .get(&crate::SessionId::new(target.session_id.clone())?)
        .unwrap();
    assert!(
        owner.observed_threads().is_empty(),
        "ACP is never a Native observation"
    );
    let (session, agent) = fixture
        .runtime
        .workspaces
        .directory_state
        .directory_facts(&target.thread_id)
        .unwrap();
    assert!(session.native_mode.is_none());
    assert!(matches!(agent.backend, crate::AgentBackend::Acp { .. }));
    let native_paths = fixture
        .runtime
        .store
        .product()
        .paths()
        .session_paths(&fixture.workspace.id, &target.thread_id)?;
    let tool_history = fixture.runtime.store.history(&target.thread_id).await?;
    let reader = tool_history.reader();
    let demand = crate::history::HistoryDemand::default();
    assert!(
        reader
            .turns_page(None, None, demand)
            .await?
            .entries
            .is_empty()
    );
    assert!(
        reader
            .costs_page(None, None, demand)
            .await?
            .entries
            .is_empty()
    );
    reader.close().await;
    assert!(!native_paths.session_manifest().exists());
    let reused = fixture
        .runtime
        .acp()
        .open_session(OpenAcpSessionRequest {
            thread_id: Some(target.thread_id.clone()),
            intent: AcpOpenIntent::New,
            account_id: "business-peer".into(),
            expected_connection_revision: fixture.revision,
            workspace_id: fixture.workspace.id.clone(),
        })
        .await?;
    assert_eq!(reused.target, target);
    assert!(reused.observation.is_none());
    let unavailable = fixture
        .runtime
        .acp()
        .list_sessions(target.clone(), ListSessionsRequest::new())
        .await
        .unwrap_err();
    assert_eq!(unavailable.kind, AcpBusinessFailureKind::Unsupported);
    let run = fixture
        .runtime
        .acp()
        .prompt_session(
            target.clone(),
            vec![pl_acp::session::schema::ContentBlock::Text(
                pl_acp::session::schema::TextContent::new("hello"),
            )],
        )
        .await?;
    loop {
        if let AcpSessionEvent::Completed { completed } =
            open.observation.as_mut().unwrap().recv().await.unwrap()
        {
            assert_eq!(completed.run, run);
            assert!(completed.result.is_ok());
            break;
        }
    }
    let entry = fixture
        .runtime
        .config_runtime
        .read_acp_definitions()
        .definitions["business-peer"]
        .clone();
    let mut disabled = entry.definition;
    disabled.enabled = false;
    fixture
        .runtime
        .config_runtime
        .save_acp_definition(&disabled, Some(entry.document_revision))?;
    assert!(
        fixture
            .runtime
            .acp()
            .prompt_session(target.clone(), vec![])
            .await
            .is_err(),
        "disabled account must revoke existing business admission"
    );
    let pid = fixture.pid("pid")?;
    let close = fixture.runtime.acp().close_session(target.clone()).await?;
    assert!(close.local_complete, "{close:?}");
    assert!(
        fixture
            .runtime
            .acp()
            .submit_composer(
                target.clone(),
                "closed-composer-operation".into(),
                "hello".into(),
                vec![],
            )
            .await
            .is_err()
    );
    let methods = std::fs::read_to_string(fixture.home.path().join("calls"))?;
    assert_eq!(
        methods
            .lines()
            .filter(|method| *method == "initialize")
            .count(),
        1,
        "Composer calls must never initialize or reopen a missing session"
    );
    assert_eq!(
        methods
            .lines()
            .filter(|method| *method == "session/load")
            .count(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(fixture.home.path().join("business-calls"))?
            .lines()
            .filter(|method| *method == "session/new")
            .count(),
        0
    );
    assert!(
        !methods.lines().any(|method| method == "session/list"),
        "unsupported list must not fallback"
    );
    fixture.runtime.shutdown_runtime().await?;
    assert!(
        !PathBuf::from(format!("/proc/{pid}")).exists(),
        "account shutdown must reap the process"
    );
    Ok(())
}

#[tokio::test]
async fn auth_failure_preserves_real_guidance_and_no_phantom_catalog() -> Result<()> {
    let fixture = Fixture::new("auth").await?;
    let mut open = fixture.open().await?;
    let failure = timeout(Duration::from_secs(15), async {
        loop {
            if let AcpSessionEvent::Failed { error } = open
                .observation
                .as_mut()
                .unwrap()
                .recv()
                .await
                .context("failure event")?
            {
                return Ok::<_, anyhow::Error>(error);
            }
        }
    })
    .await??;
    assert_eq!(failure.kind, AcpBusinessFailureKind::Rpc);
    assert_eq!(failure.auth_methods.len(), 1);
    assert_eq!(failure.auth_methods[0].id, "login");
    assert!(
        fixture
            .runtime
            .workspaces
            .directory_state
            .directory_facts(&open.target.thread_id)
            .is_none()
    );
    let pid = fixture.pid("pid")?;
    assert!(
        PathBuf::from(format!("/proc/{pid}")).exists(),
        "failed business session must retain shared account connection"
    );
    fixture.runtime.shutdown_runtime().await?;
    assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
    Ok(())
}

#[tokio::test]
async fn formal_prompt_keeps_host_prefix_on_wire_and_only_user_input_in_entries() -> Result<()> {
    use crate::acp_schema::{ContentBlock, TextContent};
    use futures::FutureExt;
    use std::panic::AssertUnwindSafe;

    let fixture = Fixture::new("normal").await?;
    let outcome = AssertUnwindSafe(async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        let user = vec![
            ContentBlock::Text(TextContent::new("visible first")),
            ContentBlock::Text(TextContent::new("visible second")),
        ];
        let run = fixture
            .runtime
            .acp()
            .prompt_session(open.target.clone(), user.clone())
            .await?;
        let observer = open.observation.as_mut().context("formal observer")?;
        let mut local_user = Vec::new();
        timeout(Duration::from_secs(15), async {
            loop {
                match observer
                    .recv()
                    .await
                    .context("formal prompt observation ended")?
                {
                    AcpSessionEvent::EntryPage { changes } => {
                        for change in changes {
                            if let AcpEntryChange::Message {
                                index,
                                part,
                                kind: AcpEntryKind::User,
                                operation_id,
                                chunks,
                            } = change
                            {
                                assert_eq!((index, part), (0, 0));
                                assert_eq!(operation_id, None);
                                local_user.extend(chunks.into_iter().map(|chunk| chunk.content));
                            }
                        }
                    }
                    AcpSessionEvent::Completed { completed } => {
                        assert_eq!(completed.run, run);
                        assert!(completed.result.is_ok());
                        return Ok::<_, anyhow::Error>(());
                    }
                    AcpSessionEvent::Failed { error } => {
                        anyhow::bail!("formal prompt failed: {error:?}")
                    }
                    AcpSessionEvent::Gap { gap } => anyhow::bail!("formal prompt gap: {gap:?}"),
                    _ => {}
                }
            }
        })
        .await??;
        assert_eq!(
            local_user, user,
            "host context must not enter the local user item"
        );
        let requests = std::fs::read_to_string(fixture.home.path().join("business-prompts.jsonl"))?;
        let prompts = requests
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        assert_eq!(prompts.len(), 1);
        let sent = prompts[0].as_array().context("outbound prompt blocks")?;
        assert!(
            sent.len() > user.len(),
            "host workflow context must remain on the wire"
        );
        assert_eq!(
            serde_json::Value::Array(sent[sent.len() - user.len()..].to_vec()),
            serde_json::to_value(&user)?
        );
        let prefix = &sent[..sent.len() - user.len()];
        assert!(prefix.iter().any(|block| {
            block["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("[Studio Host State]"))
        }));
        for block in prefix {
            assert_eq!(
                block["annotations"]["audience"],
                serde_json::json!(["assistant"])
            );
        }
        assert!(
            fixture
                .runtime
                .acp()
                .close_session(open.target)
                .await?
                .local_complete
        );
        Ok::<_, anyhow::Error>(())
    })
    .catch_unwind()
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    match outcome {
        Ok(result) => result?,
        Err(panic) => std::panic::resume_unwind(panic),
    }
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn dynamic_host_state_is_confirmed_deduplicated_and_reset_after_compaction_or_reopen()
-> Result<()> {
    use futures::FutureExt;
    use pl_tool_plan::{PlanState, PlanTransitionArgs};
    use std::panic::AssertUnwindSafe;

    async fn turn(
        fixture: &Fixture,
        open: &mut crate::AcpSessionOpen,
        mode: &str,
    ) -> Result<AcpRunId> {
        std::fs::write(fixture.home.path().join("mode"), mode)?;
        let run = fixture
            .runtime
            .acp()
            .prompt_session(open.target.clone(), vec!["no tools needed".into()])
            .await?;
        timeout(Duration::from_secs(15), async {
            loop {
                match open
                    .observation
                    .as_mut()
                    .context("observer")?
                    .recv()
                    .await
                    .context("closed")?
                {
                    AcpSessionEvent::Completed { completed } if completed.run == run => {
                        assert_eq!(completed.result.is_ok(), mode != "prompt-fail");
                        return Ok::<_, anyhow::Error>(());
                    }
                    AcpSessionEvent::Failed { error } => anyhow::bail!("{error:?}"),
                    _ => {}
                }
            }
        })
        .await??;
        Ok(run)
    }

    let fixture = Fixture::new("normal").await?;
    let outcome = AssertUnwindSafe(async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        let target = open.target.clone();
        let first = turn(&fixture, &mut open, "normal").await?;
        let initial = fixture
            .runtime
            .acp()
            .read_agent_info(target.clone())
            .await?
            .latest_turn_host_state
            .context("initial injected state")?;
        assert_eq!(initial.run_sequence, Some(first.sequence));
        turn(&fixture, &mut open, "normal").await?;
        let unchanged = fixture
            .runtime
            .acp()
            .read_agent_info(target.clone())
            .await?
            .latest_turn_host_state
            .context("retained state")?;
        assert_eq!(
            unchanged, initial,
            "an omitted block must not rewrite the sidebar"
        );

        let owner = fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("owner")?;
        let resources = owner
            .resident_acp(&target.thread_id)?
            .context("resources")?;
        resources
            .workflow_plan
            .get()
            .context("workflow plan")?
            .transition_plan_fixture(
                PlanTransitionArgs {
                    target_state: PlanState::Drafting,
                    content: Some("# Changed plan\n\n- Check state delivery".into()),
                    reason: Some("change dynamic host state".into()),
                    expected_revision: Some(0),
                    feedback: None,
                    force: false,
                    idempotency_key: None,
                },
                super::AcpPlanToolContext {
                    call_id: "host-state-plan".into(),
                    turn_id: "host-state-turn".into(),
                    now_ms: 1_700_000_000_000,
                },
            )
            .await?;
        turn(&fixture, &mut open, "prompt-fail").await?;
        assert_eq!(
            fixture
                .runtime
                .acp()
                .read_agent_info(target.clone())
                .await?
                .latest_turn_host_state,
            Some(initial.clone()),
            "a real peer RPC error cannot replace the last confirmed sidebar state"
        );
        let retry = turn(&fixture, &mut open, "normal").await?; // Failed RPC did not confirm.
        let changed = fixture
            .runtime
            .acp()
            .read_agent_info(target.clone())
            .await?
            .latest_turn_host_state
            .context("changed injected state")?;
        assert_eq!(changed.run_sequence, Some(retry.sequence));
        assert_ne!(changed.content, initial.content);
        turn(&fixture, &mut open, "normal").await?; // Confirmed identical content omitted.
        resources
            .workflow_plan
            .get()
            .context("workflow plan")?
            .transition_plan_fixture(
                PlanTransitionArgs {
                    target_state: PlanState::Drafting,
                    content: Some("# Pending changed plan\n\n- Reset before confirmation".into()),
                    reason: Some("exercise compaction with an unconfirmed dynamic block".into()),
                    expected_revision: Some(1),
                    feedback: None,
                    force: false,
                    idempotency_key: None,
                },
                super::AcpPlanToolContext {
                    call_id: "host-state-plan-2".into(),
                    turn_id: "host-state-turn-2".into(),
                    now_ms: 1_700_000_000_001,
                },
            )
            .await?;
        turn(&fixture, &mut open, "host-state-compaction").await?; // Reset during this prompt.
        assert_eq!(
            fixture
                .runtime
                .acp()
                .read_agent_info(target.clone())
                .await?
                .latest_turn_host_state,
            Some(changed.clone()),
            "the old response carrying a pending dynamic block cannot restore the compaction reset"
        );
        let cancelled = turn(&fixture, &mut open, "prompt-cancelled").await?;
        turn(&fixture, &mut open, "normal").await?; // Cancelled business response did confirm.
        let after_compaction = fixture
            .runtime
            .acp()
            .read_agent_info(target.clone())
            .await?
            .latest_turn_host_state
            .context("confirmed after compaction")?;
        assert_ne!(after_compaction.content, changed.content);
        assert_eq!(
            fixture
                .runtime
                .acp()
                .read_agent_info(target.clone())
                .await?
                .latest_turn_host_state
                .context("post-compaction state")?
                .run_sequence,
            Some(cancelled.sequence)
        );

        let prompts = std::fs::read_to_string(fixture.home.path().join("business-prompts.jsonl"))?;
        let prompts = prompts
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let states = prompts
            .iter()
            .map(|prompt| {
                prompt
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|block| block["text"].as_str())
                    .filter(|text| text.starts_with("[Studio Host State]\n"))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            states.iter().map(Vec::len).collect::<Vec<_>>(),
            [1, 0, 1, 1, 0, 1, 1, 0]
        );
        assert_eq!(states[0][0], initial.content);
        assert_eq!(states[2][0], changed.content);
        assert_eq!(states[3][0], changed.content);
        assert_eq!(states[5][0], after_compaction.content);
        assert_eq!(states[6][0], after_compaction.content);
        let remote_sid = fixture
            .runtime
            .acp()
            .session_snapshot(target.clone())
            .await?
            .acp_session_id
            .context("remote session")?;
        assert!(
            fixture
                .runtime
                .acp()
                .close_session(target.clone())
                .await?
                .local_complete
        );

        let mut reopened = fixture
            .runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "business-peer".into(),
                expected_connection_revision: fixture.revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: Some(target.thread_id.clone()),
                intent: AcpOpenIntent::Load {
                    session_id: remote_sid,
                },
            })
            .await?;
        Fixture::ready(&mut reopened).await?;
        assert!(
            fixture
                .runtime
                .acp()
                .read_agent_info(reopened.target.clone())
                .await?
                .latest_turn_host_state
                .is_none()
        );
        let run = turn(&fixture, &mut reopened, "normal").await?;
        let reopened_state = fixture
            .runtime
            .acp()
            .read_agent_info(reopened.target.clone())
            .await?
            .latest_turn_host_state
            .context("reopened state")?;
        assert_eq!(
            reopened_state.content, after_compaction.content,
            "the same text must be resent after reopening the same remote session"
        );
        assert_eq!(reopened_state.run_sequence, Some(run.sequence));
        assert!(
            fixture
                .runtime
                .acp()
                .close_session(reopened.target)
                .await?
                .local_complete
        );
        Ok::<_, anyhow::Error>(())
    })
    .catch_unwind()
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    match outcome {
        Ok(result) => result?,
        Err(panic) => std::panic::resume_unwind(panic),
    }
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn first_prompt_failure_keeps_published_instance_closeable() -> Result<()> {
    let fixture = Fixture::new("prompt-fail").await?;
    let mut open = fixture.open().await?;
    Fixture::ready(&mut open).await?;
    fixture
        .runtime
        .acp()
        .prompt_session(
            open.target.clone(),
            vec![pl_acp::session::schema::ContentBlock::Text(
                pl_acp::session::schema::TextContent::new("fail"),
            )],
        )
        .await?;
    loop {
        if let AcpSessionEvent::Completed { completed } =
            open.observation.as_mut().unwrap().recv().await.unwrap()
        {
            assert!(completed.result.is_err());
            break;
        }
    }
    assert!(
        fixture
            .runtime
            .acp()
            .read_agent_info(open.target.clone())
            .await?
            .latest_turn_host_state
            .is_none(),
        "a first peer RPC error has not confirmed any sidebar context"
    );
    assert!(
        fixture
            .runtime
            .acp()
            .session_snapshot(open.target.clone())
            .await?
            .ready
    );
    let original = open.target.clone();
    assert!(
        fixture
            .runtime
            .acp()
            .close_session(open.target)
            .await?
            .local_complete
    );
    let mut reopened = fixture
        .runtime
        .acp()
        .open_session(OpenAcpSessionRequest {
            account_id: "business-peer".into(),
            expected_connection_revision: fixture.revision,
            workspace_id: fixture.workspace.id.clone(),
            thread_id: Some(original.thread_id.clone()),
            intent: AcpOpenIntent::Load {
                session_id: "remote-one".into(),
            },
        })
        .await?;
    Fixture::ready(&mut reopened).await?;
    assert_eq!(reopened.target.agent_id, original.agent_id);
    assert_ne!(reopened.target.instance, original.instance);
    let stale = fixture
        .runtime
        .acp()
        .interrupt_session(
            original,
            AcpRunId {
                instance: 1,
                sequence: 1,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(stale.kind, AcpBusinessFailureKind::Stale);
    assert!(
        fixture
            .runtime
            .acp()
            .close_session(reopened.target)
            .await?
            .local_complete
    );
    fixture.runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn slow_observation_replays_complete_content_without_losing_publication_or_identity()
-> Result<()> {
    let fixture = Fixture::new("large-replay").await?;
    fixture
        .runtime
        .acp()
        .set_permission_policy(pl_acp::session::AutomaticPermissionPolicy::Manual);
    let mut open = fixture
        .open_intent(AcpOpenIntent::Load {
            session_id: "remote-one".into(),
        })
        .await?;
    timeout(Duration::from_secs(15), open.completion.wait()).await??;
    // Publication must complete while the original observation is still unread.
    let observation = open.observation.as_mut().unwrap();
    let expected: Vec<_> = (0..65).map(|i| format!("history {i}")).collect();
    let mut content = Vec::new();
    timeout(Duration::from_secs(15), async {
        loop {
            match observation
                .recv()
                .await
                .context("original observation ended")?
            {
                AcpSessionEvent::EntryPage { changes } => {
                    for change in changes {
                        let AcpEntryChange::Message {
                            index,
                            part,
                            kind,
                            operation_id: None,
                            chunks,
                        } = change
                        else {
                            anyhow::bail!("expected a text entry");
                        };
                        assert_eq!((index, part, kind), (0, 0, AcpEntryKind::Text));
                        for chunk in chunks {
                            content.push(
                                serde_json::to_value(chunk)?["content"]["text"]
                                    .as_str()
                                    .context("history text")?
                                    .to_owned(),
                            );
                        }
                    }
                }
                AcpSessionEvent::Initialized { .. } => {}
                AcpSessionEvent::Ready { .. } => break,
                other => anyhow::bail!("unexpected replay event: {other:?}"),
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    assert_eq!(content, expected);
    let snapshot = fixture
        .runtime
        .acp()
        .session_snapshot(open.target.clone())
        .await?;
    assert_eq!(snapshot.acp_session_id.as_deref(), Some("remote-one"));
    assert!(snapshot.ready);
    assert!(snapshot.observation_gap.is_none());
    let (_, agent) = fixture
        .runtime
        .workspaces
        .directory_state
        .directory_facts(&open.target.thread_id)
        .unwrap();
    let crate::AgentBackend::Acp { reference } = agent.backend else {
        panic!("ACP reference");
    };
    assert_eq!(reference.acp_session_id, "remote-one");
    let request = OpenAcpSessionRequest {
        account_id: reference.account_id,
        expected_connection_revision: fixture.revision,
        workspace_id: fixture.workspace.id.clone(),
        thread_id: Some(open.target.thread_id.clone()),
        intent: AcpOpenIntent::Recover {
            session_id: reference.acp_session_id.clone(),
        },
    };
    for wrong in [
        OpenAcpSessionRequest {
            thread_id: None,
            ..request.clone()
        },
        OpenAcpSessionRequest {
            thread_id: None,
            intent: AcpOpenIntent::Load {
                session_id: reference.acp_session_id.clone(),
            },
            ..request.clone()
        },
        OpenAcpSessionRequest {
            intent: AcpOpenIntent::Recover {
                session_id: "other-remote".into(),
            },
            ..request.clone()
        },
    ] {
        assert!(fixture.runtime.acp().open_session(wrong).await.is_err());
    }
    drop(open.observation.take());
    let mut recovered = fixture.runtime.acp().open_session(request.clone()).await?;
    assert_eq!(recovered.target, open.target);
    assert!(!recovered.history_incomplete && recovered.active_run.is_none());
    let observation = recovered.observation.as_mut().context("new observation")?;
    let mut replayed = Vec::new();
    timeout(Duration::from_secs(15), async {
        while replayed.len() < expected.len() {
            match observation
                .recv()
                .await
                .context("reattached observation ended")?
            {
                AcpSessionEvent::EntryPage { changes } => {
                    for change in changes {
                        let AcpEntryChange::Message {
                            index,
                            part,
                            kind,
                            operation_id: None,
                            chunks,
                        } = change
                        else {
                            anyhow::bail!("expected a replayed text entry");
                        };
                        assert_eq!((index, part, kind), (0, 0, AcpEntryKind::Text));
                        for chunk in chunks {
                            replayed.push(
                                serde_json::to_value(chunk)?["content"]["text"]
                                    .as_str()
                                    .context("replayed text")?
                                    .to_owned(),
                            );
                        }
                    }
                }
                AcpSessionEvent::Initialized { .. } | AcpSessionEvent::Ready { .. } => {}
                other => anyhow::bail!("unexpected reattached event: {other:?}"),
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    assert_eq!(replayed, expected);
    let shared = fixture.runtime.acp().open_session(request).await?;
    assert_eq!(shared.target, open.target);
    assert!(shared.observation.is_none());
    assert!(!shared.history_incomplete);
    assert_eq!(
        std::fs::read_to_string(fixture.home.path().join("business-calls"))?,
        "session/load\n",
    );
    // A slow/replaced content reader must retain the actual permission channel.
    let desktop = observe_acp_desktop(&fixture.runtime)?;
    assert_acp_desktop(&desktop, false, 0).await?;
    std::fs::write(fixture.home.path().join("mode"), "mcp-permission")?;
    std::fs::write(
        fixture.home.path().join("permission-request.json"),
        serde_json::to_vec(&serde_json::json!({
            "toolCall": {"toolCallId": "external", "title": "Review external action"},
            "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}]
        }))?,
    )?;
    let run = fixture
        .runtime
        .acp()
        .prompt_session(
            recovered.target.clone(),
            vec![pl_acp::session::schema::ContentBlock::Text(
                pl_acp::session::schema::TextContent::new("permission after replay"),
            )],
        )
        .await?;
    let observer = recovered.observation.as_mut().context("current observer")?;
    timeout(Duration::from_secs(15), async {
        let mut permission_answered = false;
        loop {
            match observer
                .recv()
                .await
                .context("permission observation ended")?
            {
                AcpSessionEvent::Permission { id, request, .. } => {
                    assert_eq!(id.instance, run.instance);
                    assert_eq!(request.session_id.to_string(), "remote-one");
                    // A fast peer can request permission before the directory
                    // observes Running. The permission itself is held for us.
                    let mut activity = next_acp_desktop(&desktop).await?;
                    if activity.has_work {
                        assert_eq!(activity.interaction_watermark, 0);
                        activity = next_acp_desktop(&desktop).await?;
                    }
                    assert_eq!(
                        activity,
                        DesktopActivity {
                            has_work: false,
                            interaction_watermark: 1,
                        }
                    );
                    let invalid = fixture
                        .runtime
                        .acp()
                        .answer_permission(
                            recovered.target.clone(),
                            id,
                            Some("invalid".into()),
                            false,
                        )
                        .await
                        .unwrap_err();
                    assert_eq!(invalid.kind, AcpBusinessFailureKind::InvalidOption);
                    fixture
                        .runtime
                        .acp()
                        .answer_permission(
                            recovered.target.clone(),
                            id,
                            Some("allow".into()),
                            false,
                        )
                        .await?;
                    permission_answered = true;
                }
                AcpSessionEvent::Completed { completed } => {
                    assert!(permission_answered);
                    assert_eq!(completed.run, run);
                    assert!(completed.result.is_ok());
                    assert_eq!(completed.summary, "actual answer");
                    return Ok::<_, anyhow::Error>(());
                }
                AcpSessionEvent::Initialized { .. }
                | AcpSessionEvent::Ready { .. }
                | AcpSessionEvent::EntryPage { .. }
                | AcpSessionEvent::WorkflowStateUpdated { .. }
                | AcpSessionEvent::ActivityUpdated { .. }
                | AcpSessionEvent::ActiveSkillsUpdated { .. }
                | AcpSessionEvent::Update { .. } => {}
                other => anyhow::bail!("permission path lost after replay: {other:?}"),
            }
        }
    })
    .await??;
    let outcome: serde_json::Value = serde_json::from_slice(&std::fs::read(
        fixture.home.path().join("permission-outcome.json"),
    )?)?;
    assert_eq!(outcome["optionId"], "allow");
    desktop.close().await?;
    assert!(
        fixture
            .runtime
            .acp()
            .close_session(open.target)
            .await?
            .local_complete
    );
    fixture.runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn recover_retires_the_lost_instance_without_replaying_unknown_prompt() -> Result<()> {
    let fixture = Fixture::new("prompt-exit").await?;
    let mut original = fixture.open().await?;
    Fixture::ready(&mut original).await?;
    let owner_id = crate::SessionId::new(original.target.session_id.clone())?;
    let owner = fixture
        .runtime
        .session_commands
        .domain
        .table()
        .get(&owner_id)
        .context("Session owner")?;
    let old_resources = owner
        .resident_acp(&original.target.thread_id)?
        .context("old instance")?;
    let pid = fixture.pid("pid")?;
    let started = pl_provider_fixture::proc_start_ticks(pid).context("original ACP process")?;
    let run = fixture
        .runtime
        .acp()
        .prompt_session(
            original.target.clone(),
            vec![acp_schema::ContentBlock::Text(
                acp_schema::TextContent::new("unknown old prompt"),
            )],
        )
        .await?;
    timeout(
        Duration::from_secs(10),
        old_resources.session()?.wait_for_termination(),
    )
    .await?;
    let old = old_resources.session()?.snapshot().await?;
    assert!(old.closing);
    match old.last_completed {
        Some(completed) => {
            assert_eq!(super::projection::run(completed.run), run);
            assert!(completed.result.is_err());
        }
        None => assert_eq!(old.active_run.map(super::projection::run), Some(run)),
    }
    std::fs::write(fixture.home.path().join("mode"), "replay")?;
    timeout(Duration::from_secs(15), async {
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
                            && matches!(account.connection, AcpConnectionState::Ready)
                    })
            {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await??;
    wait_original_processes_reaped(
        &[(pid, started)],
        tokio::time::Instant::now() + Duration::from_secs(5),
    )
    .await?;

    // The old account has released the physical resources. Retirement still
    // has to wait for the member permit before it can erase the close target.
    assert!(old_resources.outcome().await.local_complete());
    let permit = owner.agent_operation(&original.target.thread_id).await;
    let mut retirement =
        Box::pin(owner.retire_acp_instance(&original.target.thread_id, &old_resources));
    tokio::select! {
        biased;
        result = &mut retirement => anyhow::bail!("retirement crossed the close permit: {result:?}"),
        () = std::future::ready(()) => {}
    }
    let still_resident = owner
        .resident_acp(&original.target.thread_id)?
        .context("close target under permit")?;
    assert!(std::sync::Arc::ptr_eq(&still_resident, &old_resources));
    drop(retirement);
    drop(permit);

    let request = OpenAcpSessionRequest {
        account_id: "business-peer".into(),
        expected_connection_revision: fixture.revision,
        workspace_id: fixture.workspace.id.clone(),
        thread_id: Some(original.target.thread_id.clone()),
        intent: AcpOpenIntent::Recover {
            session_id: "remote-one".into(),
        },
    };
    // Keep a real Recover after its old-instance check and before registry
    // removal. Two other Recover callers can replace the instance meanwhile.
    let (entered, resume) = old_resources
        .retirement_pause
        .arm(&original.target.thread_id);
    let mut late = Box::pin(fixture.runtime.acp().open_session(request.clone()));
    tokio::select! {
        result = &mut late => anyhow::bail!("Recover skipped the retired instance: {:?}", result.err()),
        reached = entered => reached?,
    }
    let (first, second) = tokio::join!(
        fixture.runtime.acp().open_session(request.clone()),
        fixture.runtime.acp().open_session(request),
    );
    let (mut first, mut second) = (first?, second?);
    assert_eq!(first.target, second.target);
    assert_eq!(first.target.agent_id, original.target.agent_id);
    assert_ne!(first.target.instance, original.target.instance);
    assert_ne!(first.observation.is_some(), second.observation.is_some());
    if first.observation.is_some() {
        Fixture::ready(&mut first).await?;
    } else {
        Fixture::ready(&mut second).await?;
    }
    assert!(std::sync::Arc::ptr_eq(
        &owner.0,
        &fixture
            .runtime
            .session_commands
            .domain
            .table()
            .get(&owner_id)
            .unwrap()
            .0
    ));
    let new_resources = owner
        .resident_acp(&first.target.thread_id)?
        .context("new instance")?;
    let wake_lease = new_resources
        .program_owner
        .get()
        .context("new Program")?
        .acquire_wake_lease("successor wake lease")?;
    owner.0.state().session.child_wake_leases.acquire(
        &first.target.thread_id,
        &first.target.thread_id,
        wake_lease,
    );
    resume.send(()).expect("late retirement still waiting");
    let late = late.await?;
    assert_eq!(late.target, first.target);
    assert!(
        owner
            .0
            .state()
            .session
            .child_wake_leases
            .tracks(&first.target.thread_id),
        "late retirement must not erase the replacement's wake lease"
    );
    let stale = fixture
        .runtime
        .acp()
        .session_snapshot(original.target)
        .await
        .unwrap_err();
    assert_eq!(stale.kind, AcpBusinessFailureKind::Stale);
    let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    assert_eq!(calls, "session/new\nsession/prompt\nsession/load\n");
    fixture.runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn cancelling_close_waiter_keeps_original_preparation_join_and_worker_tree() -> Result<()> {
    let fixture = Fixture::new("hang").await?;
    let open = fixture.open().await?;
    timeout(Duration::from_secs(15), async {
        while !fixture.home.path().join("opening").exists() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let pid = fixture.pid("pid")?;
    let child = fixture.pid("child")?;
    let processes = [pid, child].map(|pid| {
        (
            pid,
            pl_provider_fixture::proc_start_ticks(pid).expect("original ACP process"),
        )
    });
    let owner = fixture
        .runtime
        .session_commands
        .domain
        .table()
        .get(&crate::SessionId::new(open.target.session_id.clone())?)
        .unwrap();
    let resources = owner.resident_acp(&open.target.thread_id)?.unwrap();
    let runtime = fixture.runtime.clone();
    let target = open.target.clone();
    let waiter = tokio::spawn(async move { runtime.acp().close_session(target).await });
    timeout(Duration::from_secs(5), async {
        while owner.phase() == crate::session::SessionPhase::Open {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await?;
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    assert!(
        PathBuf::from(format!("/proc/{pid}")).exists(),
        "cancelling a waiter cannot kill shared server"
    );
    std::fs::write(fixture.home.path().join("release"), "continue")?;
    let report = timeout(Duration::from_secs(15), owner.close_session()).await?;
    assert!(report.is_empty(), "{report:#?}");
    assert!(!resources.has_obligations());
    assert!(PathBuf::from(format!("/proc/{pid}")).exists());
    assert!(PathBuf::from(format!("/proc/{child}")).exists());
    // The container's init can reap an orphan after the managed root exits.
    // Keep the original identities and one deadline for shutdown and observation.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    timeout_at(deadline, fixture.runtime.shutdown_runtime()).await??;
    wait_original_processes_reaped(&processes, deadline).await?;
    Ok(())
}

#[tokio::test]
async fn catalog_write_failure_retains_original_successful_reference_for_cleanup_retry()
-> Result<()> {
    let fixture = Fixture::new("prompt-fail").await?;
    let catalog = fixture.runtime.store.product().paths().catalog_file();
    let original = std::fs::read(&catalog).ok();
    if original.is_some() {
        std::fs::remove_file(&catalog)?;
    }
    std::fs::create_dir(&catalog)?;
    let mut open = fixture.open().await?;
    let error = timeout(Duration::from_secs(15), async {
        loop {
            if let AcpSessionEvent::Failed { error } = open
                .observation
                .as_mut()
                .unwrap()
                .recv()
                .await
                .context("publication failure")?
            {
                return Ok::<_, anyhow::Error>(error);
            }
        }
    })
    .await??;
    assert_eq!(error.kind, AcpBusinessFailureKind::Publication);
    let owner = fixture
        .runtime
        .session_commands
        .domain
        .table()
        .get(&crate::SessionId::new(open.target.session_id.clone())?)
        .unwrap();
    assert!(
        owner
            .resident_acp(&open.target.thread_id)?
            .unwrap()
            .has_obligations()
    );
    std::fs::remove_dir(&catalog)?;
    if let Some(original) = original {
        std::fs::write(&catalog, original)?;
    }
    assert!(
        fixture
            .runtime
            .acp()
            .close_session(open.target.clone())
            .await?
            .local_complete
    );
    let (_, agent) = fixture
        .runtime
        .workspaces
        .directory_state
        .directory_facts(&open.target.thread_id)
        .unwrap();
    let crate::AgentBackend::Acp { reference } = agent.backend else {
        panic!("ACP reference");
    };
    assert_eq!(reference.acp_session_id, "remote-one");
    let methods = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    assert_eq!(
        methods
            .lines()
            .filter(|method| *method == "session/new")
            .count(),
        1,
        "local repair must not issue a second business open"
    );
    fixture.runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn cold_callers_share_original_publication_success_and_failure() -> Result<()> {
    for fail in [false, true] {
        let fixture = Fixture::new("replay").await?;
        let mut original = fixture.open().await?;
        Fixture::ready(&mut original).await?;
        original.completion.wait().await?;
        fixture
            .runtime
            .acp()
            .close_session(original.target.clone())
            .await?;
        std::fs::write(
            fixture.home.path().join("mode"),
            if fail { "hang-auth" } else { "hang" },
        )?;
        let request = OpenAcpSessionRequest {
            account_id: "business-peer".into(),
            expected_connection_revision: fixture.revision,
            workspace_id: fixture.workspace.id.clone(),
            thread_id: Some(original.target.thread_id.clone()),
            intent: AcpOpenIntent::Load {
                session_id: "remote-one".into(),
            },
        };
        let (first, second) = tokio::join!(
            fixture.runtime.acp().open_session(request.clone()),
            fixture.runtime.acp().open_session(request),
        );
        let first = first?;
        let second = second?;
        assert_eq!(first.target, second.target);
        assert_ne!(first.target.instance, original.target.instance);
        assert_ne!(first.observation.is_some(), second.observation.is_some());
        timeout(Duration::from_secs(15), async {
            while !fixture.home.path().join("opening").exists() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(
            timeout(Duration::from_millis(20), first.completion.wait())
                .await
                .is_err()
        );
        let rename = fixture
            .runtime
            .rename_thread(
                "rename-during-load".into(),
                first.target.thread_id.clone(),
                "renamed during load".into(),
            )
            .await?;
        assert_eq!(rename.thread.title, "renamed during load");
        if !fail {
            // The existing writer's independent archive field must survive the old cold baseline.
            let (base, _) = fixture
                .runtime
                .workspaces
                .directory_state
                .directory_facts(&first.target.thread_id)
                .unwrap();
            let mut archived = base.clone();
            archived.archived = true;
            fixture
                .runtime
                .workspaces
                .directory_state
                .commit_session_update(base, archived)
                .await?;
        }
        std::fs::write(fixture.home.path().join("release"), "")?;
        let (a, b) = timeout(Duration::from_secs(15), async {
            tokio::join!(first.completion.wait(), second.completion.wait())
        })
        .await?;
        if fail {
            assert_eq!(a.unwrap_err().rpc_code, Some(-32000));
            assert_eq!(b.unwrap_err().rpc_code, Some(-32000));
            assert_eq!(
                first.completion.wait().await.unwrap_err().rpc_code,
                Some(-32000)
            );
        } else {
            a?;
            b?;
            second.completion.wait().await?;
            let member = fixture
                .runtime
                .workspaces
                .directory_state
                .directory_member(&first.target.thread_id)?
                .unwrap();
            assert_eq!(member.session.title, "renamed during load");
            assert!(member.session.archived);
            assert!(
                fixture
                    .runtime
                    .acp()
                    .close_session(first.target.clone())
                    .await?
                    .local_complete
            );
        }
        let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
        assert_eq!(
            calls.lines().filter(|line| *line == "session/new").count(),
            1
        );
        assert_eq!(
            calls.lines().filter(|line| *line == "session/load").count(),
            1
        );
        fixture.runtime.shutdown_runtime().await?;
    }
    Ok(())
}

#[tokio::test]
async fn public_acp_tree_archive_restore_delete_preserves_native_and_remote_data() -> Result<()> {
    use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

    let fixture = Fixture::new("replay").await?;
    let mut open = fixture.open().await?;
    Fixture::ready(&mut open).await?;
    let target = open.target.clone();
    assert_ne!(target.session_id, target.thread_id);
    assert_ne!(target.agent_id, target.thread_id);
    let binding = fixture
        .runtime
        .store
        .workspace_identity(&target.thread_id)
        .await?
        .context("real ACP open must persist its workspace binding")?;
    let tree = fixture
        .runtime
        .store
        .read_directory_tree(&target.thread_id)
        .await?;
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].root_thread_id, target.thread_id);
    assert_eq!(tree[0].session.session_id, target.session_id);
    assert!(!tree[0].is_native());
    let error = fixture
        .runtime
        .thread_snapshot(&target.thread_id)
        .await
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<crate::session::ThreadAssemblyError>(),
        Some(crate::session::ThreadAssemblyError::UnsupportedBackend { .. })
    ));
    assert!(
        fixture
            .runtime
            .workspaces
            .directory_state
            .thread_snapshot(&target.thread_id)
            .is_err()
    );
    let (_, mut native_session, mut native) =
        pl_studio_storage::studio_store::directory::DirectoryDelta::register_session(
            pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                session_id: "native-neighbor".into(),
                workspace_id: &fixture.workspace.id,
                title: "Native neighbor",
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                workspace_path: fixture.workspace.path.clone(),
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            },
        );
    native_session.session_id = "native-session".into();
    // Cross-namespace collision: this neighbor Agent is not the ACP Thread.
    native_session.root_agent_id = target.thread_id.clone();
    native.agent_id = native_session.root_agent_id.clone();
    native.session_id = native_session.session_id.clone();
    let native_delta = pl_studio_storage::studio_store::directory::DirectoryDelta {
        session_upserts: vec![native_session],
        agent_upserts: vec![native.clone()],
        ..Default::default()
    };
    fixture
        .runtime
        .workspaces
        .directory_state
        .commit_directory(native_delta)
        .await?;
    fixture
        .runtime
        .store
        .bind_workspace_identity(&native.thread_id, &binding)
        .await?;
    for agent_id in [&target.agent_id, &native.agent_id] {
        fixture
            .runtime
            .store
            .database()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO agent_evaluations
         (agent_id,parent_agent_id,account_id,model_id,profile_id,mode,preference,turn_id,
          revision,task_category,outcome,comment,created_at,updated_at)
         VALUES (?,?,'fixture','model','profile','profile','balanced','final',1,
                 'coding','notRated','original evaluation',1,1)",
                [agent_id.clone().into(), agent_id.clone().into()],
            ))
            .await?;
    }
    let native_history = fixture
        .runtime
        .store
        .product()
        .session_paths(&fixture.workspace.id, &native.thread_id)?;
    let native_bytes = std::fs::read(native_history.session_manifest())?;
    let archive = fixture
        .runtime
        .archive_thread("archive-acp".into(), target.thread_id.clone())
        .await?
        .context("ACP archive result")?;
    assert_eq!(archive.result.archived_root_id, target.thread_id);
    assert_eq!(
        archive
            .result
            .next_root
            .as_ref()
            .map(|row| row.thread_id.as_str()),
        Some(native.thread_id.as_str())
    );
    assert!(
        fixture
            .runtime
            .store
            .product()
            .catalog()
            .get_session(&target.session_id)
            .unwrap()
            .archived
    );
    let restored = fixture
        .runtime
        .restore_thread(target.thread_id.clone())
        .await?;
    assert!(!restored.archived);
    assert_eq!(restored.session_id, target.session_id);
    let deleted = fixture
        .runtime
        .delete_thread("delete-acp".into(), target.thread_id.clone())
        .await?
        .context("ACP delete result")?;
    assert_eq!(
        deleted.result.deleted_thread_ids,
        vec![target.thread_id.clone()]
    );
    assert!(
        fixture
            .runtime
            .store
            .workspace_identity(&target.thread_id)
            .await?
            .is_none()
    );
    assert_eq!(
        fixture
            .runtime
            .store
            .workspace_identity(&native.thread_id)
            .await?,
        Some(binding)
    );
    assert!(
        sea_orm::ConnectionTrait::query_one_raw(
            fixture.runtime.store.database(),
            sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Sqlite,
                "SELECT agent_id FROM agent_evaluations WHERE agent_id=?",
                [target.agent_id.clone().into()]
            )
        )
        .await?
        .is_none()
    );
    assert!(
        sea_orm::ConnectionTrait::query_one_raw(
            fixture.runtime.store.database(),
            sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Sqlite,
                "SELECT agent_id FROM agent_evaluations WHERE agent_id=?",
                [native.agent_id.clone().into()]
            )
        )
        .await?
        .is_some()
    );
    assert!(
        fixture
            .runtime
            .store
            .product()
            .catalog()
            .agent_by_thread(&target.thread_id)
            .is_none()
    );
    assert!(
        fixture
            .runtime
            .store
            .product()
            .catalog()
            .get_session(&target.session_id)
            .is_none()
    );
    assert!(
        fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions
            .contains_key("business-peer")
    );
    assert_eq!(
        std::fs::read(native_history.session_manifest())?,
        native_bytes
    );
    let acp_paths = fixture
        .runtime
        .store
        .product()
        .session_paths(&fixture.workspace.id, &target.thread_id)?;
    assert!(!acp_paths.session_manifest().exists());
    assert!(!acp_paths.history_database().exists());
    assert!(
        std::fs::read_to_string(fixture.home.path().join("calls"))?
            .lines()
            .all(|line| line != "session/delete")
    );
    fixture.runtime.shutdown_runtime().await?;
    Ok(())
}

struct ColdNativeLeaf {
    root: PathBuf,
    store: crate::studio::StudioStore,
    thread: crate::Thread,
    usage: std::sync::Mutex<Option<crate::studio::WorkspaceUsageLease>>,
}

impl std::fmt::Debug for ColdNativeLeaf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColdNativeLeaf")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl crate::session::StudioActivationFactory<crate::session::NativeResources> for ColdNativeLeaf {
    async fn prepare_execution(
        &self,
        identity: &crate::session::ThreadActivation,
    ) -> Result<
        (
            Option<crate::DelegationSettings>,
            Option<any_agent::thread::current::ThreadCurrent>,
        ),
        crate::session::ThreadAssemblyError,
    > {
        assert!(
            identity.parent_id().is_some(),
            "cold ACP parent became a Native root"
        );
        Ok((None, None))
    }

    async fn prepare(
        &self,
        request: crate::session::ThreadPreparation,
    ) -> Result<crate::session::StudioThreadSpec, crate::session::ThreadAssemblyError> {
        let mut spec = crate::test_support::archive_test_spec(
            request.identity.id().into(),
            request.identity.parent_id().map(str::to_owned),
            &self.root,
        );
        spec.workspace_usage = self.usage.lock().unwrap().take();
        let persistence = crate::test_support::storage::ThreadStorageSink::new(
            self.store.clone(),
            self.thread.clone(),
        )
        .await
        .map_err(|error| crate::session::ThreadAssemblyError::Resource {
            operation: "open native child history",
            source: error.into_boxed_dyn_error(),
        })?;
        spec.history_sink = Some(persistence.binding());
        Ok(spec)
    }
}

#[tokio::test]
async fn cold_native_child_uses_real_acp_root_identity_and_workspace_without_parent_activation()
-> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let mut open = fixture.open().await?;
    Fixture::ready(&mut open).await?;
    fixture
        .runtime
        .acp()
        .close_session(open.target.clone())
        .await?;
    let root = fixture
        .runtime
        .store
        .directory_member(&open.target.thread_id)?
        .unwrap();
    let child = crate::studio::records::AgentDirectoryRecord {
        agent_id: "native-leaf-agent".into(),
        thread_id: "native-leaf-thread".into(),
        session_id: root.session.session_id.clone(),
        parent_agent_id: Some(root.agent.agent_id.clone()),
        role: "fixture".into(),
        title: Some("Native child".into()),
        backend: crate::AgentBackend::Native {
            config: crate::NativeAgentConfig {
                route: None,
                system_instructions: None,
            },
            status: crate::ThreadStatus::Idle,
        },
        explicitly_closed: false,
        created_at: 1,
        updated_at: 1,
    };
    fixture
        .runtime
        .workspaces
        .directory_state
        .commit_directory(pl_studio_storage::studio_store::directory::DirectoryDelta {
            agent_upserts: vec![child.clone()],
            ..Default::default()
        })
        .await?;
    let member = fixture
        .runtime
        .store
        .directory_member(&child.thread_id)?
        .unwrap();
    assert_eq!(
        member.parent_thread_id.as_deref(),
        Some(root.agent.thread_id.as_str())
    );
    assert_eq!(member.root_thread_id, root.agent.thread_id);
    assert_ne!(member.root_thread_id, member.session.session_id);
    let (physical, _) =
        crate::studio::worktree::workspace_preparation::root_session_workspace_root(
            &fixture.runtime.store,
            &fixture.runtime.workspaces.worktrees,
            &fixture.runtime.workspaces.directory_state,
            &fixture.runtime.workspaces.ssh_manager,
            &root,
            &fixture.workspace,
            PathBuf::from(&root.session.workspace_path),
        )
        .await?;
    assert_eq!(physical, dunce::canonicalize(&fixture.workspace.path)?);
    let usage = fixture
        .runtime
        .session_commands
        .thread_factory
        .reserve_workspace_use(&child.thread_id, &fixture.workspace)
        .await?;
    fixture
        .runtime
        .session_commands
        .thread_factory
        .assign_workspace_use(&usage, &fixture.workspace, &physical)
        .await?;
    let root_identity = crate::AgentThreadIdentity {
        session_id: crate::SessionId::new(root.session.session_id.clone())?,
        agent_id: crate::AgentId::new(root.agent.agent_id.clone())?,
        parent_agent_id: None,
        thread_id: crate::ThreadId::new(root.agent.thread_id.clone())?,
    };
    let owner = fixture
        .runtime
        .session_commands
        .domain
        .table()
        .materialize(&root_identity.session_id)?;
    owner.retain_directory_identity(&root_identity)?;
    let leaf = owner
        .activate(
            fixture
                .runtime
                .session_commands
                .thread_factory
                .activation(&child.thread_id)?,
            ColdNativeLeaf {
                root: physical,
                store: fixture.runtime.store.clone(),
                thread: fixture
                    .runtime
                    .workspaces
                    .directory_state
                    .thread_snapshot(&child.thread_id)?
                    .unwrap(),
                usage: std::sync::Mutex::new(Some(usage)),
            },
        )
        .await?;
    assert!(owner.resident_acp(&root.agent.thread_id)?.is_none());
    assert!(owner.observed_thread(&root.agent.thread_id).is_none());
    assert!(owner.observed_thread(&child.thread_id).is_some());
    let report = owner.close_session().await;
    assert!(report.is_empty(), "{report:#?}");
    assert_eq!(
        leaf.snapshot().lifecycle,
        any_agent::thread::ThreadLifecycle::Closed
    );
    let native_paths = fixture
        .runtime
        .store
        .product()
        .session_paths(&fixture.workspace.id, &child.thread_id)?;
    let manifest = std::fs::read_to_string(native_paths.session_manifest())?;
    assert!(manifest.contains(&root.agent.thread_id));
    let acp_paths = fixture
        .runtime
        .store
        .product()
        .session_paths(&fixture.workspace.id, &root.agent.thread_id)?;
    assert!(!acp_paths.session_manifest().exists());
    let calls = std::fs::read_to_string(fixture.home.path().join("business-calls"))?;
    assert_eq!(
        calls.lines().filter(|line| *line == "session/new").count(),
        1
    );
    assert_eq!(
        calls.lines().filter(|line| *line == "session/load").count(),
        0
    );
    fixture.runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn project_archive_preserves_distinct_acp_session_namespace() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let mut open = fixture.open().await?;
    Fixture::ready(&mut open).await?;
    assert_ne!(open.target.session_id, open.target.thread_id);
    let pid = fixture.pid("pid")?;
    assert!(
        fixture
            .runtime
            .archive_project(&fixture.workspace.id)
            .await?
            .is_some()
    );
    let session = fixture
        .runtime
        .store
        .product()
        .catalog()
        .get_session(&open.target.session_id)
        .unwrap();
    assert!(session.archived);
    assert!(
        PathBuf::from(format!("/proc/{pid}")).exists(),
        "project archive must not close account connection"
    );
    assert!(PathBuf::from(&fixture.workspace.path).is_dir());
    assert!(
        fixture
            .runtime
            .config_runtime
            .read_acp_definitions()
            .definitions
            .contains_key("business-peer")
    );
    fixture.runtime.shutdown_runtime().await?;
    assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
    Ok(())
}

#[tokio::test]
async fn project_archive_cancels_unpublished_acp_preparation() -> Result<()> {
    // Block initialization, before either a business open or background probe can run.
    // This isolates archive cancellation from remote-session close and auth cleanup.
    let fixture = Fixture::new("initialize-hold").await?;
    let open = fixture.open().await?;
    timeout(Duration::from_secs(15), async {
        while !fixture.home.path().join("initializing").exists() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let pid = fixture.pid("pid")?;
    assert!(
        fixture
            .runtime
            .store
            .product()
            .catalog()
            .agent_by_thread(&open.target.thread_id)
            .is_none()
    );

    let archived = timeout(
        Duration::from_secs(15),
        fixture.runtime.archive_project(&fixture.workspace.id),
    )
    .await;
    let completion = timeout(Duration::from_secs(15), open.completion.wait()).await;
    let unpublished = fixture
        .runtime
        .store
        .product()
        .catalog()
        .agent_by_thread(&open.target.thread_id)
        .is_none();
    let account_alive = PathBuf::from(format!("/proc/{pid}")).exists();
    // Release the fixture even if archiving failed; cleanup must not introduce
    // a second blocked-protocol fault that obscures the archive result.
    std::fs::write(fixture.home.path().join("release-init"), "continue")?;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    assert_eq!(
        archived??.context("archived project")?.id,
        fixture.workspace.id
    );
    assert!(
        completion?.is_err(),
        "archiving must cancel the original open"
    );
    assert!(
        unpublished,
        "cancelled preparation must not publish a member"
    );
    assert!(
        account_alive,
        "archiving must retain the shared account connection"
    );
    shutdown?;
    assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
    Ok(())
}

pub(super) async fn enter_acp_planning(owner: &super::AcpWorkflowPlanOwner) -> Result<()> {
    let current = owner.workflow_current_json()?;
    let transition = owner
        .workflow_transition(
            serde_json::from_value(serde_json::json!({
                "revision": current["revision"],
                "targetStateId": "planning",
                "force": true,
                "completion": { "reason": "prepare interactions", "summary": "plan", "evidence": ["e"] }
            }))?,
            crate::workflow_tool::machine::WorkflowOperation {
                turn_id: "prompt".into(),
                call_id: "enter-planning".into(),
            },
            "enter-planning".into(),
        )
        .await?;
    assert_eq!(transition["snapshot"]["currentStateId"], "planning");
    Ok(())
}

pub(super) fn restore_acp_plan_file(path: &std::path::Path, saved: &std::path::Path) -> Result<()> {
    if saved.try_exists()? {
        // The current-thread fixture cannot poll the writer between removing
        // the obstruction and putting back the exact original bytes.
        if path.is_dir() {
            std::fs::remove_dir(path)?;
        }
        std::fs::rename(saved, path)?;
    }
    Ok(())
}

#[tokio::test]
async fn parked_acp_work_updates_an_unopened_row_and_reattaches_with_exact_stop() -> Result<()> {
    use super::resources::continuation::{
        ContinuationContext, ContinuationDelivery, ContinuationFuture, ContinuationReadiness,
        ContinuationReadinessSource, ParkRegistration,
    };
    use crate::AcpDirectoryActivity::{Parked, Running};
    use pl_acp::session::{RunId, schema};
    use std::sync::Arc;
    use tokio::sync::watch;

    struct Pending(watch::Sender<u64>);
    impl ContinuationReadinessSource for Pending {
        fn check(&self) -> ContinuationFuture<ContinuationReadiness> {
            Box::pin(async { Ok(ContinuationReadiness::Pending) })
        }

        fn changes(&self) -> watch::Receiver<u64> {
            self.0.subscribe()
        }
    }
    impl ContinuationDelivery for Pending {
        fn content(&self, _: ContinuationContext) -> ContinuationFuture<schema::ContentBlock> {
            panic!("a pending park must not be dispatched");
        }
    }

    let fixture = Fixture::new("prompt-hold").await?;
    let runtime = &fixture.runtime;
    let release = fixture.home.path().join("release");
    let result = timeout(Duration::from_secs(20), async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target.clone();
        drop(open.observation.take());
        let row = runtime.observe_thread(target.thread_id.clone())?;
        let next_row = || async {
            Ok::<_, anyhow::Error>(
                row.next()
                    .await?
                    .context("directory observation ended")?
                    .row
                    .context("published ACP row")?
                    .acp_activity,
            )
        };
        assert_eq!(next_row().await?, None);
        let run = runtime
            .acp()
            .prompt_session(
                target.clone(),
                vec![schema::ContentBlock::Text(schema::TextContent::new(
                    "Hold and park",
                ))],
            )
            .await?;
        assert_eq!(next_row().await?, Some(Running));
        let session_owner = runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("session owner")?;
        let resources = session_owner
            .resident_acp(&target.thread_id)?
            .context("ACP resources")?;
        let pending = Arc::new(Pending(watch::channel(0).0));
        resources
            .register_park(ParkRegistration {
                park_id: "hold".into(),
                condition: "all".into(),
                targets: vec!["task:park-test".into()],
                origin: RunId {
                    instance: run.instance,
                    sequence: run.sequence,
                },
                generation: resources.generation.clone(),
                readiness: pending.clone(),
                delivery: pending,
            })
            .await?;
        assert_eq!(
            runtime
                .acp()
                .session_snapshot(target.clone())
                .await?
                .activity,
            AcpSessionActivity::Running { run },
        );
        tokio::fs::write(&release, b"release").await?;
        // An intermediate empty row would falsely end the logical work.
        assert_eq!(next_row().await?, Some(Parked));
        assert_acp_desktop(&observe_acp_desktop(runtime)?, true, 0).await?;
        let info = runtime.acp().read_agent_info(target.clone()).await?;
        assert_eq!(info.connection_status, "ready");
        assert_eq!(info.activity, AcpSessionActivity::Parked { run });
        let mut reattached = runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "business-peer".into(),
                expected_connection_revision: fixture.revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: Some(target.thread_id.clone()),
                intent: AcpOpenIntent::Recover {
                    session_id: "remote-one".into(),
                },
            })
            .await?;
        assert_eq!(reattached.activity, AcpSessionActivity::Parked { run });
        assert_eq!(reattached.active_run, None);
        Fixture::ready(&mut reattached).await?;
        let wrong = AcpRunId {
            sequence: run.sequence + 1,
            ..run
        };
        assert!(
            runtime
                .acp()
                .interrupt_session(target.clone(), wrong)
                .await
                .is_err()
        );
        assert_eq!(
            runtime
                .acp()
                .session_snapshot(target.clone())
                .await?
                .activity,
            AcpSessionActivity::Parked { run }
        );
        runtime.acp().interrupt_session(target.clone(), run).await?;
        assert_eq!(
            runtime.acp().session_snapshot(target).await?.activity,
            AcpSessionActivity::Cancelled
        );
        if next_row().await? == Some(crate::AcpDirectoryActivity::Cancelling) {
            assert_eq!(next_row().await?, None);
        }
        assert_acp_desktop(&observe_acp_desktop(runtime)?, false, 0).await?;
        row.close().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await;
    tokio::fs::write(release, b"release").await?;
    let shutdown = runtime.shutdown_runtime().await;
    result??;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn acp_resolved_interactions_wake_once_after_the_original_prompt_ends() -> Result<()> {
    use super::AcpPlanToolContext;
    use crate::AcpDirectoryActivity::{Cancelling, Running, WaitingInteraction};
    use pl_tool_plan::{PlanState, PlanTransitionArgs};

    let fixture = Fixture::new("prompt-hold").await?;
    let release = fixture.home.path().join("release");
    let runtime = &fixture.runtime;
    let mut plan_backup = None;
    let result = timeout(Duration::from_secs(20), async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target.clone();
        let desktop = observe_acp_desktop(runtime)?;
        assert_acp_desktop(&desktop, false, 0).await?;
        let row = runtime.observe_thread(target.thread_id.clone())?;
        let initial = row.next().await?.context("initial directory row")?;
        anyhow::ensure!(
            initial
                .row
                .context("published ACP row")?
                .acp_activity
                .is_none()
        );
        let activity = |expected| {
            let row = &row;
            async move {
                loop {
                    let frame = row.next().await?.context("activity observation ended")?;
                    if frame.row.context("published ACP row")?.acp_activity == expected {
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            }
        };
        let owner = runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(target.session_id.clone())?)
            .context("ACP session owner")?;
        let resources = owner
            .resident_acp(&target.thread_id)?
            .context("ACP resources")?;
        let plan = resources
            .workflow_plan
            .get()
            .context("ACP workflow owner")?;
        let content = || {
            vec![crate::acp_schema::ContentBlock::Text(
                crate::acp_schema::TextContent::new("Hold the original ACP prompt"),
            )]
        };
        let run = runtime
            .acp()
            .prompt_session(target.clone(), content())
            .await?;
        activity(Some(Running)).await?;
        assert_acp_desktop(&desktop, true, 0).await?;

        enter_acp_planning(plan).await?;

        let caller = tokio_util::sync::CancellationToken::new();
        let questions = vec![crate::UserQuestion {
            id: "choice".into(),
            header: "Choice".into(),
            question: "Which option?".into(),
            options: None,
        }];
        let (receipt, accepted) = plan
            .ask_user(
                "question".into(),
                questions.clone(),
                "ask".into(),
                "question-hash".into(),
                &caller,
            )
            .await?
            .into_parts()?;
        assert_eq!(receipt["status"], "pending");
        assert_eq!(accepted.as_deref(), Some("question"));
        activity(Some(WaitingInteraction)).await?;
        assert_acp_desktop(&desktop, false, 1).await?;
        // An MCP caller leaving and observation recovery preserve the durable card.
        caller.cancel();
        drop(open.observation.take());
        let mut recovered = runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "business-peer".into(),
                expected_connection_revision: fixture.revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: Some(target.thread_id.clone()),
                intent: AcpOpenIntent::Recover {
                    session_id: "remote-one".into(),
                },
            })
            .await?;
        assert_eq!(recovered.target, target);
        assert_eq!(recovered.active_run, Some(run));
        assert!(matches!(
            recovered.workflow_state.as_ref().context("recovered workflow")?.pending_interaction,
            Some(crate::AcpPendingInteraction::Question { ref id, .. }) if id == "question"
        ));
        Fixture::ready(&mut recovered).await?;
        let caller = tokio_util::sync::CancellationToken::new();
        let (receipt, accepted) = plan
            .ask_user(
                "duplicate-question".into(),
                questions,
                "ask".into(),
                "question-hash".into(),
                &caller,
            )
            .await?
            .into_parts()?;
        assert_eq!(receipt["interactionId"], "question");
        assert!(accepted.is_none());
        runtime
            .acp()
            .answer_host_interaction(
                target.clone(),
                "question".into(),
                AcpHostInteractionAnswer::Cancel,
            )
            .await?;
        // The domain can generate a result before MCP hands it to the peer.
        // Even repeated lookups at this boundary must leave one reminder due.
        for _ in 0..2 {
            let (queried, accepted) = plan
                .interaction_status(Some("question".into()), None, &caller)?
                .into_parts()?;
            assert_eq!(queried["status"], "cancelled");
            assert!(accepted.is_none());
        }
        activity(Some(Running)).await?;
        assert_acp_desktop(&desktop, true, 1).await?;

        let (receipt, accepted) = plan
            .transition_from_tool(
                PlanTransitionArgs {
                    target_state: PlanState::AwaitingConfirmation,
                    content: Some("# ACP plan\n\n- Continue work".into()),
                    feedback: None,
                    reason: None,
                    force: false,
                    expected_revision: Some(0),
                    idempotency_key: None,
                },
                AcpPlanToolContext {
                    call_id: "plan".into(),
                    turn_id: "prompt".into(),
                    now_ms: 1_700_000_000_000,
                },
                &caller,
                true,
                "plan".into(),
                "plan-hash".into(),
            )
            .await?
            .into_parts()?;
        assert_eq!(receipt["status"], "pending");
        assert_eq!(accepted.as_deref(), Some("plan"));
        activity(Some(WaitingInteraction)).await?;
        assert_acp_desktop(&desktop, false, 2).await?;
        let plan_file = runtime
            .store
            .product()
            .session_resources_dir_for(&fixture.workspace.id, &target.thread_id)?
            .join("acp-plan.json");
        let original = plan_file.with_extension("saved.json");
        plan_backup = Some((plan_file.clone(), original.clone()));
        tokio::fs::rename(&plan_file, &original).await?;
        tokio::fs::create_dir(&plan_file).await?;
        let failed = runtime
            .acp()
            .answer_host_interaction(
                target.clone(),
                "plan".into(),
                AcpHostInteractionAnswer::RevisePlan {
                    feedback: "Keep this feedback on failure".into(),
                },
            )
            .await;
        restore_acp_plan_file(&plan_file, &original)?;
        let error = failed.expect_err("blocked Plan write must fail");
        assert!(error.message.contains("persist ACP state"));
        let host = runtime
            .acp()
            .session_snapshot(target.clone())
            .await?
            .workflow_state
            .context("ACP host state")?;
        assert!(matches!(
            host.pending_interaction,
            Some(crate::AcpPendingInteraction::PlanConfirmation { id }) if id == "plan"
        ));
        assert_eq!(
            host.plan.context("pending Plan")?.state,
            crate::plan_tool::AgentSessionPlanPhase::AwaitingConfirmation
        );
        let (first, second) = tokio::join!(
            runtime.acp().answer_host_interaction(
                target.clone(),
                "plan".into(),
                AcpHostInteractionAnswer::ApprovePlan
            ),
            runtime.acp().answer_host_interaction(
                target.clone(),
                "plan".into(),
                AcpHostInteractionAnswer::ApprovePlan
            ),
        );
        first?;
        second?;
        activity(Some(Running)).await?;
        assert_acp_desktop(&desktop, true, 2).await?;
        desktop.close().await?;

        let session = resources.session()?;
        let mut completions = session.completion_changes();
        runtime.acp().interrupt_session(target.clone(), run).await?;
        activity(Some(Cancelling)).await?;
        let still_active = session.snapshot().await?;
        assert_eq!(
            still_active.active_run.map(|sdk| sdk.sequence),
            Some(run.sequence)
        );
        assert!(still_active.last_completed.is_none());
        // The answers have committed. Block the worker's first durable
        // attempt and release the holding peer in that order.
        let mut wake_errors = resources.interaction_wakeup_errors();
        tokio::fs::rename(&plan_file, &original).await?;
        tokio::fs::create_dir(&plan_file).await?;
        tokio::fs::write(&release, b"release").await?;
        let reserve_failed = wake_errors
            .wait_for(|failure| failure.is_some())
            .await?
            .as_deref()
            .is_some_and(|error| error.contains("reserve attempt"));
        restore_acp_plan_file(&plan_file, &original)?;
        assert!(reserve_failed);
        while *completions.borrow_and_update() < 3 {
            completions.changed().await?;
        }
        let woke = session
            .snapshot()
            .await?
            .last_completed
            .context("wakeup terminal")?;
        assert_eq!(woke.run.sequence, run.sequence + 2);
        assert!(woke.result.is_ok());
        let (decision, accepted) = plan
            .interaction_status(Some("plan".into()), None, &caller)?
            .into_parts()?;
        assert_eq!(decision["decision"], "approved");
        assert!(accepted.is_none());
        let workflow = plan.snapshot();
        assert!(workflow.pending_interaction.is_none());
        assert_eq!(workflow.plan.context("approved Plan")?.revision, 2);
        let closed = runtime.acp().close_session(target).await?;
        assert!(closed.local_complete);
        let calls = tokio::fs::read_to_string(fixture.home.path().join("business-calls")).await?;
        assert_eq!(
            calls
                .lines()
                .filter(|call| *call == "session/prompt")
                .count(),
            3
        );
        Ok::<_, anyhow::Error>(())
    })
    .await;
    if let Some((path, saved)) = plan_backup {
        restore_acp_plan_file(&path, &saved)?;
    }
    // The peer may still be holding a prompt if an observation or transition failed.
    tokio::fs::write(&release, b"release").await?;
    let shutdown = runtime.shutdown_runtime().await;
    result??;
    shutdown?;
    Ok(())
}

fn observe_acp_desktop(runtime: &StudioRuntime) -> Result<ThreadsObservation> {
    runtime.observe_threads(
        ThreadDirectoryQuery {
            filter: ThreadDirectoryFilter::DesktopActivity,
            ..Default::default()
        },
        ThreadDirectoryWindow {
            before: None,
            limit: 1,
        },
    )
}

async fn assert_acp_desktop(
    observation: &ThreadsObservation,
    has_work: bool,
    interaction_watermark: u64,
) -> Result<()> {
    assert_eq!(
        next_acp_desktop(observation).await?,
        DesktopActivity {
            has_work,
            interaction_watermark,
        },
    );
    Ok(())
}

async fn next_acp_desktop(observation: &ThreadsObservation) -> Result<DesktopActivity> {
    timeout(Duration::from_secs(5), observation.next())
        .await??
        .context("desktop directory observation ended")?
        .desktop_activity
        .context("desktop directory activity missing")
}

#[tokio::test]
async fn acp_cold_reopen_delivers_the_saved_decision_through_the_new_instance() -> Result<()> {
    let fixture = Fixture::new("prompt-hold").await?;
    let runtime = &fixture.runtime;
    let release = fixture.home.path().join("release");
    let result = timeout(Duration::from_secs(20), async {
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        opened.completion.wait().await?;
        let original = opened.target.clone();
        let owner = runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(original.session_id.clone())?)
            .context("original ACP owner")?;
        let resources = owner
            .resident_acp(&original.thread_id)?
            .context("original ACP resources")?;
        let plan = resources
            .workflow_plan
            .get()
            .context("ACP workflow owner")?;
        runtime
            .acp()
            .prompt_session(
                original.clone(),
                vec![crate::acp_schema::ContentBlock::Text(
                    crate::acp_schema::TextContent::new("Hold the original ACP prompt"),
                )],
            )
            .await?;
        enter_acp_planning(plan).await?;
        let caller = tokio_util::sync::CancellationToken::new();
        for id in ["unknown-attempt", "recovered-decision"] {
            let (receipt, _) = plan
                .ask_user(
                    id.into(),
                    vec![crate::UserQuestion {
                        id: "choice".into(),
                        header: "Choice".into(),
                        question: format!("Continue with {id}?"),
                        options: None,
                    }],
                    "ask".into(),
                    format!("{id}-hash"),
                    &caller,
                )
                .await?
                .into_parts()?;
            assert_eq!(receipt["status"], "pending");
            runtime
                .acp()
                .answer_host_interaction(
                    original.clone(),
                    id.into(),
                    AcpHostInteractionAnswer::Cancel,
                )
                .await?;
            if id == "unknown-attempt" {
                // Simulate losing the submission receipt at the durable attempt
                // boundary. Leave finish uncalled. The active fixture prompt
                // keeps the original worker parked while we stage the record.
                assert_eq!(plan.claim_interaction_wake().as_deref(), Some(id));
                assert!(plan.begin_interaction_wake(id).await?);
            }
        }
        let (closed, ()) =
            tokio::try_join!(runtime.acp().close_session(original.clone()), async {
                // Fence the old worker before allowing the original run to settle.
                resources.cancellation.cancelled().await;
                tokio::fs::write(&release, b"release").await?;
                Ok::<_, anyhow::Error>(())
            })?;
        assert!(closed.local_complete);
        assert!(
            plan.answer_interaction("recovered-decision", AcpHostInteractionAnswer::Cancel)
                .await
                .is_err(),
            "the closed instance's retained owner must reject further writes"
        );
        let calls_path = fixture.home.path().join("business-calls");
        let calls = tokio::fs::read_to_string(&calls_path).await?;
        assert_eq!(
            calls
                .lines()
                .filter(|call| *call == "session/prompt")
                .count(),
            1
        );

        let mut reopened = runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "business-peer".into(),
                expected_connection_revision: fixture.revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: Some(original.thread_id.clone()),
                intent: AcpOpenIntent::Load {
                    session_id: "remote-one".into(),
                },
            })
            .await?;
        assert_ne!(reopened.target.instance, original.instance);
        Fixture::ready(&mut reopened).await?;
        reopened.completion.wait().await?;
        assert_eq!(
            runtime
                .acp()
                .answer_host_interaction(
                    original,
                    "recovered-decision".into(),
                    AcpHostInteractionAnswer::Cancel,
                )
                .await
                .expect_err("an old target cannot answer after reopen")
                .kind,
            AcpBusinessFailureKind::Stale
        );
        let observer = reopened
            .observation
            .as_mut()
            .context("reopened ACP observation")?;
        loop {
            if let AcpSessionEvent::Completed { completed } = observer
                .recv()
                .await
                .context("reopened observation ended before wakeup")?
            {
                assert_eq!(completed.run.sequence, 1);
                assert!(completed.result.is_ok());
                break;
            }
        }
        let reopened_resources = runtime
            .session_commands
            .domain
            .table()
            .get(&crate::SessionId::new(reopened.target.session_id.clone())?)
            .context("reopened ACP owner")?
            .resident_acp(&reopened.target.thread_id)?
            .context("reopened ACP resources")?;
        let reopened_plan = reopened_resources
            .workflow_plan
            .get()
            .context("reopened workflow owner")?;
        let recovered_status = |id: &str| {
            let (status, _) = reopened_plan
                .interaction_status(Some(id.into()), None, &caller)?
                .into_parts()?;
            Ok::<_, anyhow::Error>(status)
        };
        assert_eq!(recovered_status("unknown-attempt")?["status"], "cancelled");
        assert_eq!(
            recovered_status("recovered-decision")?["status"],
            "cancelled"
        );
        assert!(
            runtime
                .acp()
                .close_session(reopened.target)
                .await?
                .local_complete
        );
        let calls = tokio::fs::read_to_string(calls_path).await?;
        assert_eq!(
            calls.lines().filter(|call| *call == "session/load").count(),
            1
        );
        assert_eq!(
            calls
                .lines()
                .filter(|call| *call == "session/prompt")
                .count(),
            2
        );
        Ok::<_, anyhow::Error>(())
    })
    .await;
    tokio::fs::write(&release, b"release").await?;
    let shutdown = runtime.shutdown_runtime().await;
    result??;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn acp_workflow_and_plan_state_recover_after_shutdown_and_restart() -> Result<()> {
    use super::AcpPlanToolContext;
    use crate::{StudioHostKind, StudioRuntime, StudioRuntimeOptions};
    use pl_tool_plan::{PlanState, PlanTransitionArgs};

    let fixture = Fixture::new("normal").await?;
    let studio_home = fixture.home.path().join("studio");
    let account_rev = fixture.revision;
    let workspace_id = fixture.workspace.id.clone();

    let mut open1 = fixture.open().await?;
    let target1 = open1.target.clone();
    Fixture::ready(&mut open1).await?;
    open1.completion.wait().await?;
    let snap1 = fixture
        .runtime
        .acp()
        .session_snapshot(target1.clone())
        .await?;
    let remote_sid = snap1.acp_session_id.context("opened ACP session id")?;

    // Turn 1 initializes the auto workflow run at `triage`.
    fixture
        .runtime
        .acp()
        .prompt_session(
            target1.clone(),
            vec![crate::acp_schema::ContentBlock::Text(
                crate::acp_schema::TextContent::new("turn 1 before shutdown"),
            )],
        )
        .await?;
    timeout(Duration::from_secs(10), async {
        let observer = open1.observation.as_mut().context("observer1")?;
        loop {
            match observer.recv().await.context("stream1 ended")? {
                AcpSessionEvent::Completed { .. } => return Ok::<_, anyhow::Error>(()),
                AcpSessionEvent::Failed { error } => anyhow::bail!("turn 1 failed: {error:?}"),
                _ => {}
            }
        }
    })
    .await??;

    // Mutate ACP workflow (triage -> simple -> planning) and Plan (save a non-blocking draft).
    let owner1 = fixture
        .runtime
        .session_commands
        .domain
        .table()
        .get(&crate::SessionId::new(target1.session_id.clone())?)
        .context("owner1")?;
    let resources1 = owner1
        .resident_acp(&target1.thread_id)?
        .context("resources1")?;
    let wp1 = resources1.workflow_plan.get().cloned().context("wp1")?;
    let cur = wp1.workflow_current_json()?;
    let rev1 = cur["revision"].as_u64().context("rev1")?;
    wp1.workflow_transition(
        serde_json::from_value(serde_json::json!({
            "revision": rev1,
            "targetStateId": "simple",
            "completion": { "reason": "start simple", "summary": "s", "evidence": ["e"] }
        }))?,
        crate::workflow_tool::machine::WorkflowOperation {
            turn_id: "acp-turn-1".into(),
            call_id: "acp-wf-1".into(),
        },
        "h1".into(),
    )
    .await?;
    let escalated = wp1
        .workflow_transition(
            serde_json::from_value(serde_json::json!({
                "revision": rev1 + 1,
                "targetStateId": "planning",
                "completion": { "reason": "escalate", "summary": "p", "evidence": ["e"] }
            }))?,
            crate::workflow_tool::machine::WorkflowOperation {
                turn_id: "acp-turn-1".into(),
                call_id: "acp-wf-2".into(),
            },
            "h2".into(),
        )
        .await?;
    assert_eq!(escalated["accepted"], true);
    assert_eq!(escalated["snapshot"]["currentStateId"], "planning");

    let plan_outcome = wp1
        .transition_plan_fixture(
            PlanTransitionArgs {
                target_state: PlanState::Drafting,
                content: Some("# ACP Restart Plan\n\n- step 1".into()),
                feedback: None,
                reason: Some("commit plan before restart".into()),
                force: false,
                expected_revision: Some(0),
                idempotency_key: None,
            },
            AcpPlanToolContext {
                call_id: "acp-plan-1".into(),
                turn_id: "acp-turn-1".into(),
                now_ms: 1_700_000_000_000,
            },
        )
        .await?;
    assert!(plan_outcome.accepted && !plan_outcome.forced);

    // Drop observation before shutting down runtime.
    drop(open1);
    fixture.runtime.shutdown_runtime().await?;

    // Restart StudioRuntime pointing at the same `studio_home`.
    let restarted = StudioRuntime::initialize(StudioRuntimeOptions {
        studio_home: Some(studio_home),
        host: StudioHostKind::Test,
        host_mcp_source: crate::HostMcpSource::External,
        ..StudioRuntimeOptions::desktop()
    })
    .await?;

    // Cold workflow graph read succeeds even before ACP process reload.
    let cold_graph = restarted
        .thread_workflow_graph(&target1.thread_id)
        .await?
        .context("cold ACP workflow graph")?;
    assert_eq!(cold_graph.mode_id, crate::mode::ThreadModeId::auto());
    let definition = restarted
        .modes()
        .read_definition(&crate::mode::ThreadModeId::auto())
        .context("auto mode definition")?;
    let workflow = definition
        .document
        .workflow
        .as_ref()
        .context("auto mode workflow")?;
    assert_eq!(cold_graph.states.len(), workflow.states.len());
    assert_eq!(cold_graph.edges.len(), workflow.transitions.len());

    // Reopen persisted ACP thread via Load and verify state restoration.
    let mut open2 = restarted
        .acp()
        .open_session(OpenAcpSessionRequest {
            account_id: "business-peer".into(),
            expected_connection_revision: account_rev,
            workspace_id,
            thread_id: Some(target1.thread_id.clone()),
            intent: AcpOpenIntent::Load {
                session_id: remote_sid,
            },
        })
        .await?;
    let target2 = open2.target.clone();
    Fixture::ready(&mut open2).await?;
    open2.completion.wait().await?;

    let wf2 = open2
        .workflow_state
        .clone()
        .context("restored ACP workflow_state on open")?;
    let run2 = wf2.run.context("restored ACP run")?;
    assert_eq!(run2.current_state_id, "planning");
    assert_eq!(run2.visited_state_ids, vec!["triage", "simple", "planning"]);
    let plan2 = wf2.plan.context("restored ACP plan")?;
    assert_eq!(
        plan2.state,
        crate::plan_tool::AgentSessionPlanPhase::Drafting
    );
    assert_eq!(plan2.revision, 1);
    assert!(
        plan2
            .document
            .context("restored ACP plan doc")?
            .markdown
            .contains("ACP Restart Plan")
    );

    // Turn 2 after restart preserves `planning` (does not reset to `triage`).
    restarted
        .acp()
        .prompt_session(
            target2.clone(),
            vec![crate::acp_schema::ContentBlock::Text(
                crate::acp_schema::TextContent::new("turn 2 after restart"),
            )],
        )
        .await?;
    timeout(Duration::from_secs(10), async {
        let observer = open2.observation.as_mut().context("observer2")?;
        loop {
            match observer.recv().await.context("stream2 ended")? {
                AcpSessionEvent::Completed { .. } => return Ok::<_, anyhow::Error>(()),
                AcpSessionEvent::Failed { error } => anyhow::bail!("turn 2 failed: {error:?}"),
                _ => {}
            }
        }
    })
    .await??;

    let snap2 = restarted.acp().session_snapshot(target2).await?;
    let run_after_turn2 = snap2
        .workflow_state
        .context("post-restart snapshot workflow_state")?
        .run
        .context("post-restart run")?;
    assert_eq!(run_after_turn2.current_state_id, "planning");

    restarted.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn first_acp_observation_subscribes_when_the_program_owner_is_ready() -> Result<()> {
    use any_agent::{context::OpaquePayload, thread::external::ExternalProgram};
    use tokio_util::sync::CancellationToken;

    let fixture = Fixture::new("replay").await?;
    let mut open = fixture.open().await?;
    Fixture::ready(&mut open).await?;
    let session = fixture
        .runtime
        .session_commands
        .domain
        .table()
        .get(&crate::SessionId::new(open.target.session_id.clone())?)
        .context("Studio session")?;
    let resources = session
        .resident_acp(&open.target.thread_id)?
        .context("ACP resources")?;
    let owner = resources
        .program_owner
        .get()
        .context("original Program owner")?;
    let receipt = owner
        .submit_external(
            ExternalProgram {
                input: OpaquePayload::text("return 'first-observation'"),
                client_request_id: None,
                prompt_id: None,
            },
            CancellationToken::new(),
        )
        .await?;
    let observation = open
        .observation
        .as_mut()
        .context("initial ACP observation")?;
    timeout(Duration::from_secs(5), async {
        while let Some(event) = observation.recv().await {
            if let AcpSessionEvent::HostToolsUpdated { calls } = event
                && let Some(call) = calls
                    .iter()
                    .find(|call| call.task_id.as_deref() == Some(receipt.id.as_str()))
                && let crate::WorkGroupMember::ToolCall {
                    arguments,
                    status,
                    payload_json,
                    tool_name,
                    call_id,
                    ..
                } = &call.member
                && status == "succeeded"
            {
                assert_eq!(tool_name, "run_code");
                assert_eq!(receipt.id, format!("task:{call_id}"));
                assert_eq!(arguments.as_deref(), Some("return 'first-observation'"));
                assert!(call.parent_call_id.is_none() && !call.historical);
                let payload: serde_json::Value = serde_json::from_str(payload_json)?;
                assert!(payload["codeRef"].is_object());
                assert!(payload["outputRef"].is_object());
                assert!(payload.get("receiptRef").is_none());
                return Ok::<_, anyhow::Error>(());
            }
        }
        anyhow::bail!("ACP observation ended before the original Program result");
    })
    .await??;
    let source = "return tools.list_commands({domain='workspace', activeOnly=true})";
    let nested = owner
        .submit_external(
            ExternalProgram {
                input: OpaquePayload::text(source),
                client_request_id: None,
                prompt_id: None,
            },
            CancellationToken::new(),
        )
        .await?;
    timeout(Duration::from_secs(5), async {
        let mut parent = None;
        let mut child = None;
        while let Some(event) = observation.recv().await {
            let AcpSessionEvent::HostToolsUpdated { calls } = event else {
                continue;
            };
            for call in calls {
                let crate::WorkGroupMember::ToolCall {
                    call_id,
                    status,
                    tool_name,
                    payload_json,
                    ..
                } = call.member
                else {
                    continue;
                };
                if status != "succeeded" {
                    continue;
                }
                if call.task_id.as_ref() == Some(&nested.id) {
                    assert_eq!(tool_name, "run_code");
                    parent = Some((
                        call_id,
                        serde_json::from_str::<serde_json::Value>(&payload_json)?,
                    ));
                } else if tool_name == "list_commands" {
                    child = Some((call_id, call.parent_call_id));
                }
            }
            if let (Some((program, payload)), Some((target, owner_id))) = (&parent, &child) {
                assert_eq!(owner_id.as_ref(), Some(program));
                assert_eq!(
                    payload.pointer("/data/state/output/forwardedCallIds"),
                    Some(&serde_json::json!([target]))
                );
                return Ok::<_, anyhow::Error>(());
            }
        }
        anyhow::bail!("ACP observation ended before the nested operation");
    })
    .await??;
    fixture.runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn acp_worktree_root_publishes_preparation_and_supports_dirty_archive_restore_and_delete()
-> Result<()> {
    let fixture = Fixture::new("config").await?;
    init_local_git(&fixture)?;
    let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Worktree).await?;
    let request = draft_request(&fixture, &draft, "acp-worktree-lifecycle");
    let state = fixture.runtime.submit_session_draft(request, None).await?;
    let crate::DraftStartState::AcpSettled { target, .. } = state else {
        anyhow::bail!("unexpected state: {state:?}");
    };
    let preparation = fixture
        .runtime
        .store
        .thread_preparation(&target.thread_id)
        .await?
        .context("acp worktree preparation record")?;
    assert!(
        preparation.published,
        "published ACP root session must mark its thread_preparation published"
    );

    let lease = fixture
        .runtime
        .workspaces
        .worktrees
        .get(&target.thread_id)
        .context("acp lease")?;
    let wt_path = std::path::PathBuf::from(&lease.path);
    let slot_dir = wt_path.parent().context("acp worktree slot")?.to_owned();

    // Create a branch, commit once, then leave both tracked and untracked changes.
    fixture
        .runtime
        .create_thread_worktree_branch(target.thread_id.clone(), "feat/acp-branch".into())
        .await?;
    std::fs::write(wt_path.join("committed.txt"), b"committed\n")?;
    for args in [
        vec!["add", "committed.txt"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e.invalid",
            "commit",
            "--quiet",
            "-m",
            "acp commit",
        ],
    ] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&wt_path)
            .output()?;
        anyhow::ensure!(out.status.success());
    }
    std::fs::write(wt_path.join("committed.txt"), b"edited after commit\n")?;
    std::fs::write(wt_path.join("dirty_untracked.txt"), b"acp dirty\n")?;

    fixture
        .runtime
        .archive_thread("arch-acp-dirty".into(), target.thread_id.clone())
        .await?
        .context("acp archive reply")?;
    assert!(!wt_path.exists());
    assert!(!slot_dir.exists(), "empty ACP worktree slot must be pruned");

    fixture
        .runtime
        .restore_thread(target.thread_id.clone())
        .await?;
    assert_eq!(
        std::fs::read(wt_path.join("committed.txt"))?,
        b"edited after commit\n"
    );
    assert_eq!(
        std::fs::read(wt_path.join("dirty_untracked.txt"))?,
        b"acp dirty\n"
    );

    fixture
        .runtime
        .delete_thread("del-acp-dirty".into(), target.thread_id)
        .await?
        .context("acp delete reply")?;
    assert!(!wt_path.exists());
    assert!(!slot_dir.exists());
    fixture.runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn acp_worktree_root_deletes_dirty_warm_cold_missing_and_heals_unpublished_preparation()
-> Result<()> {
    for scenario in [
        "warm_dirty_delete",
        "cold_dirty_delete",
        "missing_wt_delete",
    ] {
        let fixture = Fixture::new("config").await?;
        init_local_git(&fixture)?;
        let draft = save_start_draft(&fixture, crate::ThreadWorkspaceMode::Worktree).await?;
        let request = draft_request(&fixture, &draft, &format!("acp-{scenario}"));
        let state = fixture.runtime.submit_session_draft(request, None).await?;
        let crate::DraftStartState::AcpSettled { target, .. } = state else {
            anyhow::bail!("unexpected state: {state:?}");
        };
        let lease = fixture
            .runtime
            .workspaces
            .worktrees
            .get(&target.thread_id)
            .context("acp lease")?;
        let wt_path = std::path::PathBuf::from(&lease.path);
        let slot_dir = wt_path.parent().context("acp worktree slot")?.to_owned();

        match scenario {
            "warm_dirty_delete" => {
                std::fs::write(wt_path.join("dirty.txt"), b"acp dirty\n")?;
                let ro = wt_path.join("ro_dir");
                std::fs::create_dir_all(&ro)?;
                let ro_file = ro.join("locked.txt");
                std::fs::write(&ro_file, b"locked\n")?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&ro_file, std::fs::Permissions::from_mode(0o444))?;
                    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555))?;
                }
                #[cfg(not(unix))]
                {
                    let mut perms = std::fs::metadata(&ro_file)?.permissions();
                    perms.set_readonly(true);
                    std::fs::set_permissions(&ro_file, perms)?;
                }
                fixture
                    .runtime
                    .delete_thread(format!("del-{scenario}"), target.thread_id)
                    .await?
                    .context("acp warm delete reply")?;
                fixture.runtime.shutdown_runtime().await?;
            }
            "cold_dirty_delete" => {
                std::fs::write(wt_path.join("dirty.txt"), b"acp dirty\n")?;
                let tid = target.thread_id.clone();
                // Simulate a pre-fix persisted ACP root whose thread_preparation stayed unpublished.
                use sea_orm::ConnectionTrait as _;
                let row = fixture
                    .runtime
                    .store
                    .database()
                    .query_one_raw(sea_orm::Statement::from_sql_and_values(
                        sea_orm::DatabaseBackend::Sqlite,
                        "SELECT payload_json FROM studio_objects \
                         WHERE object_kind = 'threadPreparation' AND owner_id = ?",
                        vec![tid.clone().into()],
                    ))
                    .await?
                    .context("persisted threadPreparation row")?;
                let payload_json: String = row.try_get("", "payload_json")?;
                let mut payload: serde_json::Value = serde_json::from_str(&payload_json)?;
                payload["published"] = serde_json::Value::Bool(false);
                let updated_json = serde_json::to_string(&payload)?;
                let updated_hash = any_agent::context::content_hash(updated_json.as_bytes());
                fixture
                    .runtime
                    .store
                    .database()
                    .execute_raw(sea_orm::Statement::from_sql_and_values(
                        sea_orm::DatabaseBackend::Sqlite,
                        "UPDATE studio_objects SET payload_json = ?, payload_hash = ? \
                         WHERE object_kind = 'threadPreparation' AND owner_id = ?",
                        vec![updated_json.into(), updated_hash.into(), tid.clone().into()],
                    ))
                    .await?;
                assert!(
                    !fixture
                        .runtime
                        .store
                        .thread_preparation(&tid)
                        .await?
                        .context("unpublished preparation")?
                        .published
                );
                fixture.runtime.shutdown_runtime().await?;

                let restarted = restart_fixture(&fixture).await?;
                assert!(
                    restarted
                        .store
                        .thread_preparation(&tid)
                        .await?
                        .context("healed preparation")?
                        .published,
                    "startup reconciliation must heal pre-existing published ACP root preparations"
                );
                restarted
                    .archive_thread("arch-healed-acp".into(), tid.clone())
                    .await?
                    .context("healed acp cold archive reply")?;
                assert!(!wt_path.exists());
                restarted
                    .delete_thread(format!("del-{scenario}"), tid)
                    .await?
                    .context("healed acp cold delete reply")?;
                restarted.shutdown_runtime().await?;
            }
            "missing_wt_delete" => {
                std::fs::remove_dir_all(&wt_path)?;
                fixture
                    .runtime
                    .delete_thread(format!("del-{scenario}"), target.thread_id)
                    .await?
                    .context("acp missing wt delete reply")?;
                fixture.runtime.shutdown_runtime().await?;
            }
            _ => unreachable!(),
        }
        assert!(!wt_path.exists(), "{scenario}: worktree should be gone");
        assert!(
            !slot_dir.exists(),
            "{scenario}: empty slot should be pruned"
        );
    }
    Ok(())
}
