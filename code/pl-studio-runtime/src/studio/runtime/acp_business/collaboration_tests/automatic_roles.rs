//! Exercise the actual ACP peer, including the initial prompt and permanent close.
use super::*;
use crate::AgentWorkspaceMode::{Directory, Unrestricted, Worktree};
use crate::session::host_agent_tools::{self, AgentToolOptions, AgentToolSink};
use any_agent::{
    context::OpaquePayload,
    tool::{ToolOutput, opaque::ToolError},
};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use serde_json::{Value, json};

#[tokio::test]
async fn both_roots_spawn_automatic_acp_roles_with_their_real_workspaces() -> Result<()> {
    for native in [true, false] {
        let fixture = Fixture::new("delegation-model").await?;
        let scenario = async {
            init_close_test_repo(std::path::Path::new(&fixture.workspace.path))?;
            change_delegation_defaults(&fixture)?;
            let (owner, caller, host) = Box::pin(host(&fixture, native)).await?;
            let listed = host
                .list_delegation_models(
                    call(&host, &caller, "shared-roles"),
                    crate::ListDelegationModelsRequest {
                        account_id: Some("acp:business-peer".into()),
                        ..Default::default()
                    },
                )
                .await?;
            let account = listed.accounts.first().context("ACP candidates")?;
            assert_eq!(
                account.profile_ids,
                ["executor", "explorer", "worktree_executor"]
            );
            let mut cursor = None;
            for (role, mode) in [
                ("explorer", Unrestricted),
                ("executor", Directory),
                ("worktree_executor", Worktree),
            ] {
                let capabilities = &account.profile_capabilities[role];
                if native && role == "explorer" {
                    assert_eq!(capabilities.as_slice(), ["oneShot", "parallel"]);
                } else {
                    assert_eq!(capabilities.as_slice(), ["parallel"]);
                }
                let request = serde_json::from_value(json!({
                    "profileId": role, "taskSummary": role, "message": role,
                    "modelSelection": selection(),
                }))?;
                let spawned = Box::pin(host.spawn(call(&host, &caller, role), request)).await?;
                assert!(spawned.receipt.message_accepted, "{spawned:?}");
                assert_eq!(spawned.receipt.backend, crate::AgentBackendKind::Acp);
                let workspace = spawned.receipt.workspace.as_ref().context("workspace")?;
                assert_eq!(workspace.mode, mode);
                assert_eq!(workspace.worktree.is_some(), mode == Worktree);
                if mode == Worktree {
                    assert_ne!(workspace.root, workspace.project_root);
                    assert!(std::path::Path::new(&workspace.root).join(".git").is_file());
                }
                let child = published_spawn_identity(&fixture, &caller, &spawned)?;
                let resources = owner
                    .resident_acp(child.thread_id.as_str())?
                    .context("peer")?;
                let done = completion(&resources, 0).await?;
                assert!(done.result.is_ok());
                if native {
                    native_inbox_report(&fixture.runtime, &caller, &child, &resources, &done)
                        .await?;
                } else {
                    let (next, _, report) = acp_parent_report(&owner, &caller, cursor).await?;
                    assert_eq!(
                        report["runRef"].as_str(),
                        spawned.receipt.run_ref.as_deref()
                    );
                    cursor = Some(next);
                }
                wait_for_acknowledged_report(&resources, done.completion_sequence).await?;
                let closed = host
                    .close(
                        call(&host, &caller, &format!("close-{role}")),
                        child.agent_id.as_str(),
                        pl_tool::collaboration::thread::AgentCloseOptions::skip_evaluation(false),
                    )
                    .await?;
                assert!(
                    closed.error.is_none() && closed.agents[0].execution_closed,
                    "{closed:?}"
                );
                if mode == Worktree {
                    assert!(!std::path::Path::new(&workspace.root).exists());
                }
            }
            let prompts = read_peer_log(&fixture, "business-prompts.jsonl")?;
            assert_eq!(prompts.len(), 3);
            for (prompt, role) in prompts
                .iter()
                .zip(["explorer", "executor", "worktree_executor"])
            {
                assert_role_prompt(&host, prompt, role)?;
            }
            Ok(())
        };
        close_fixture(
            &fixture,
            std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn automatic_acp_rechecks_the_exact_enabled_builtin_before_open() -> Result<()> {
    let fixture = Fixture::new("delegation-model").await?;
    let scenario = async {
        change_delegation_defaults(&fixture)?;
        let (_, caller, host) = Box::pin(host(&fixture, true)).await?;
        let config = &fixture.runtime.config_runtime;
        config.update(config.read()?.revision, |current| {
            let mut next = current.clone();
            next.disabled_system_agents.insert("explorer".into());
            Ok(next)
        })?;
        let listed = host
            .list_delegation_models(
                call(&host, &caller, "after-disable"),
                crate::ListDelegationModelsRequest {
                    account_id: Some("acp:business-peer".into()),
                    ..Default::default()
                },
            )
            .await?;
        assert_eq!(
            listed.accounts[0].profile_ids,
            ["executor", "worktree_executor"]
        );
        let request = serde_json::from_value(json!({
            "profileId":"explorer", "taskSummary":"disabled", "message":"no prompt",
            "modelSelection":selection(),
        }))?;
        assert!(
            Box::pin(host.spawn(call(&host, &caller, "disabled"), request))
                .await
                .is_err()
        );
        assert_eq!(host.list(call(&host, &caller, "list")).await?.len(), 1);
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
async fn native_program_receives_automatic_acp_findings_without_an_inbox_copy() -> Result<()> {
    let fixture = Fixture::new("delegation-model").await?;
    let mut provider = pl_provider_fixture::FixtureServer::start(Vec::new()).await?;
    let scenario = async {
        change_delegation_defaults(&fixture)?;
        let model = discovery_fixture::configuration(&provider)?;
        let (owner, caller, host) = Box::pin(host_with_model(&fixture, true, Some(model))).await?;
        let root = owner
            .observed_thread(caller.thread_id.as_str())
            .context("Native root")?;
        let script = r#"--! wake_ms=-1
local account = tools.list_delegation_models{accountId="acp:business-peer"}.accounts[1]
local result = tools.agent_once{
  task="locate the entry point",
  modelSelection={accountId=account.accountId, modelId="gemini-helium", effort="deep"}
}
return {account=account.accountId, answer=result}"#;
        let receipt =
            native_refresh_probe(&root, &mut provider, "run_code", json!({"input":script})).await?;
        assert_eq!(receipt["account"], "acp:business-peer");
        assert_eq!(receipt["answer"]["completed"], true);
        assert_eq!(receipt["answer"]["report"]["summary"], "actual answer");
        let reference = receipt["answer"]["reportRef"]
            .as_str()
            .context("reportRef")?;
        assert!(reference.starts_with("studio.acp."));
        let snapshot = root.snapshot();
        assert!(
            !snapshot
                .inbox
                .iter()
                .any(|entry| entry.message.id == reference)
        );
        assert!(
            !snapshot
                .consumed_message_identities
                .iter()
                .any(|entry| entry.id == reference)
        );
        let prompts = read_peer_log(&fixture, "business-prompts.jsonl")?;
        assert_eq!(prompts.len(), 1);
        assert_role_prompt(&host, &prompts[0], "explorer")?;
        Ok(())
    };
    let result = std::panic::AssertUnwindSafe(Box::pin(scenario))
        .catch_unwind()
        .await;
    let closed = close_fixture(&fixture, result).await;
    let requests = provider.finish().await;
    closed?;
    assert_eq!(requests?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn native_agent_once_routes_acp_only_to_the_caller_and_joins_close() -> Result<()> {
    let fixture = Fixture::new("delegation-model-gated").await?;
    let scenario = async {
        change_delegation_defaults(&fixture)?;
        let (owner, caller, host) = Box::pin(host(&fixture, true)).await?;
        let root = owner
            .observed_thread(caller.thread_id.as_str())
            .context("Native root")?;
        let mut sink = OnceSink::default();
        host_agent_tools::register(Arc::new(host.clone()), false, false, &mut sink)?;
        let once = sink.0.context("agent_once registration")?;
        let gate = peer_gate(&fixture, "prompt-gate-port").await?;
        for (index, case) in ["success", "peer-stop", "cancel", "timeout"]
            .into_iter()
            .enumerate()
        {
            let context = call(&host, &caller, case);
            let cancellation = context.cancellation.clone();
            let input = OpaquePayload::new(
                "application/json",
                1,
                json!({
                    "task":"first child task", "modelSelection":selection(),
                    "timeoutSeconds":if case == "timeout" { 3 } else { 30 },
                })
                .to_string(),
            )?;
            let mut running = Box::pin(once.execute(input, context));
            let (_, mut release) = tokio::select! {
                result = &mut running => anyhow::bail!("premature {case} return: {result:?}"),
                gate = tokio::time::timeout(Duration::from_secs(15), receive_peer_gate(&gate)) => gate??,
            };
            let members = host.list(call(&host, &caller, "running")).await?;
            let child = members
                .iter()
                .find(|row| row["backend"] == "acp" && row["residency"] == "resident")
                .context("running ACP child")?;
            let id = child["id"].as_str().context("agentId")?;
            assert!(
                !child["actions"]
                    .as_array()
                    .context("actions")?
                    .contains(&json!("send"))
            );
            let message = AgentMessage {
                id: case.into(),
                target: id.into(),
                message: "follow up".into(),
            };
            let error = host
                .send(call(&host, &caller, "follow-up"), message)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("one-shot"), "{error}");
            match case {
                "success" | "peer-stop" => {
                    use tokio::io::AsyncWriteExt;
                    release
                        .write_all(if case == "success" { b"s" } else { b"c" })
                        .await?;
                }
                "cancel" => cancellation.cancel(),
                _ => {}
            }
            let output = tokio::time::timeout(Duration::from_secs(15), running).await?;
            if matches!(case, "success" | "peer-stop") {
                let output = output?;
                let answer = output.data().context("direct report")?;
                assert_eq!(answer["agentId"], id);
                assert_eq!(answer["completed"], case == "success");
                assert_eq!(answer["report"]["structured"], case == "success");
                if case == "success" {
                    assert_eq!(answer["report"]["summary"], "actual answer");
                    assert_eq!(answer["report"]["findings"][0]["evidence"], "file:7");
                }
                assert!(
                    answer["reportRef"]
                        .as_str()
                        .context("reportRef")?
                        .starts_with("studio.acp.")
                );
            } else {
                let error = output.unwrap_err();
                let expected = if case == "timeout" {
                    "exceeded"
                } else {
                    "cancelled"
                };
                assert!(error.to_string().contains(expected), "{error}");
            }
            let after = host.list(call(&host, &caller, "closed")).await?;
            let closed = after
                .iter()
                .find(|row| row["id"] == id)
                .context("closed child")?;
            assert_eq!(closed["lifecycle"]["kind"], "closed");
            assert_eq!(closed["residency"], "cold");
            assert_eq!(closed["actions"], json!([]));
            assert!(root.snapshot().inbox.is_empty());
            assert!(root.snapshot().consumed_message_identities.is_empty());
            assert!(owner.child_wake_bindings(id).is_empty());
            let prompts = read_peer_log(&fixture, "business-prompts.jsonl")?;
            assert_eq!(prompts.len(), index + 1);
            assert_role_prompt(&host, &prompts[index], "explorer")?;
            assert!(
                prompts[index]
                    .to_string()
                    .contains("One-shot investigation")
            );
        }
        Ok(())
    };
    close_fixture(
        &fixture,
        std::panic::AssertUnwindSafe(scenario).catch_unwind().await,
    )
    .await
}

fn selection() -> Value {
    json!({"accountId":"acp:business-peer","modelId":"gemini-helium","effort":"deep"})
}

fn assert_role_prompt(host: &StudioAgentHost, prompt: &Value, role: &str) -> Result<()> {
    let profile = host
        .catalog
        .profiles
        .iter()
        .find(|p| p.definition.definition_id == role)
        .context("frozen profile")?;
    let crate::AgentBinding::Native(binding) = &profile.binding else {
        anyhow::bail!("fixed built-in binding changed")
    };
    let instructions = binding
        .system_instructions
        .as_deref()
        .context("role instructions")?;
    assert!(!instructions.trim().is_empty());
    assert_eq!(prompt[0]["annotations"]["audience"], json!(["assistant"]));
    let text = prompt[0]["text"]
        .as_str()
        .context("ACP host instruction block")?;
    assert_eq!(text.matches(instructions).count(), 1);
    assert!(text.contains("根智能体和子智能体都在自己的会话中报告进展"));
    assert!(text.contains("普通可见 ACP 消息"));
    assert_eq!(prompt.as_array().context("prompt contents")?.len(), 2);
    Ok(())
}

/// Retain the registered tool, not a second implementation of its cancellation or dispatch.
#[derive(Default)]
struct OnceSink(Option<ToolHandle<OpaquePayload, AgentCallContext, ToolOutput, ToolError>>);

impl AgentToolSink for OnceSink {
    type Context = AgentCallContext;
    type Prepared = bool;

    fn prepare(&mut self, definition: &ToolDefinition, options: AgentToolOptions) -> Result<bool> {
        Ok(definition.name() == "agent_once" && options.parallel)
    }

    fn attach<T>(&mut self, once: bool, tool: T)
    where
        T: Tool<
                Input = OpaquePayload,
                Context = AgentCallContext,
                Output = ToolOutput,
                Error = ToolError,
            >,
    {
        if once {
            assert!(self.0.replace(ToolHandle::new(tool)).is_none());
        }
    }
}
