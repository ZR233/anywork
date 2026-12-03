use super::*;
use crate::{
    config::StudioConfig, resource_store::FileResourceStore,
    studio::runtime::acp_workspace_tools::OperationDomain,
    studio::thread_factory::PreparedAcpWorkspace,
};
use any_agent::tool::ToolOutput;
use anyhow::{Context, Result, ensure};
use pl_tool::{
    command::{ProcessControl, WorkspaceExecutionBinding},
    environment::{ExecutionEnvironment, ShellDialect},
    exec::{TOOL_EXEC, ThreadExecTool},
    execution_domain::{ExecutionDomainLease, ThreadExecutionDomains},
    workspace::{AgentWorkspace, ToolWorkspace},
};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::sync::oneshot;

fn binding(root: &Path) -> Result<PreparedAcpWorkspace> {
    Ok(PreparedAcpWorkspace {
        workspace: ToolWorkspace::new(AgentWorkspace::local(root)),
        remote: None,
        execution: WorkspaceExecutionBinding::new(
            pl_remote_helper::Executor::local()?,
            root.to_str().context("test workspace path")?,
        )?,
        environment: ExecutionEnvironment::detect_local(),
        lsp: None,
        skills: None,
        store: FileResourceStore::new(root.join("resources")),
        host_scratch: root.join("temp"),
        transfer: None,
        studio_store: None,
    })
}

fn input() -> (OpaquePayload, InvocationPolicy) {
    (
        OpaquePayload::text(String::new()),
        InvocationPolicy {
            domain: OperationDomain::Skill,
            authorization: None,
        },
    )
}

fn context(call_id: &str) -> Result<AgentCallContext> {
    Ok(AgentCallContext {
        caller: crate::AgentId::new("workspace-member")?,
        call_id: call_id.into(),
        cancellation: CancellationToken::new(),
    })
}

async fn read_pages(owner: &WorkspaceTools, id: &str) -> Result<(String, Value)> {
    let mut joined = String::new();
    let mut cursor = 0;
    loop {
        let reply = owner
            .query_task(id, Some(cursor), CancellationToken::new())
            .await?
            .context("original task")?;
        let page = reply.result.context("terminal result page")?;
        assert_eq!(page.format, "pl.host.tool-result");
        assert_eq!(page.version, 1);
        joined.push_str(&page.content);
        match page.next_cursor {
            Some(next) => {
                assert!(next > cursor);
                assert_eq!(next, joined.len());
                cursor = next;
            }
            None => {
                assert_eq!(joined.len(), page.total_bytes);
                break;
            }
        }
    }
    let value = serde_json::from_str(&joined)?;
    Ok((joined, value))
}

fn command_author(owner: &WorkspaceTools) -> ThreadExecTool {
    let binding = &owner.binding;
    let domains = Arc::new(ThreadExecutionDomains::single(
        binding.workspace.clone(),
        ExecutionDomainLease::new(binding.execution.clone(), "local", None).with_executor_commands(
            binding.environment.clone(),
            Default::default(),
            Arc::new(binding.store.command_archive(
                Arc::new(binding.execution.files()),
                binding.host_scratch.clone(),
            )),
        ),
        "Workspace",
        Some("local".into()),
    ));
    let definition = domains.exec_definition();
    ThreadExecTool::from_process_manager(owner.commands.clone(), domains, definition)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn anywork_exec_first_pipe_call_waits_for_the_original_pid_registration() -> Result<()> {
    use crate::studio::runtime::{
        acp_host_mcp::{data_output, host_result},
        acp_workspace_tools::command,
    };
    use pl_agent_tool::Tool;
    use pl_studio_mcp::{JsonInput, ProjectedInput, ToolProjection};

    let root = tempfile::tempdir()?;
    let config = StudioConfig::default_config()?;
    let owner = WorkspaceTools::new_with_handoff(
        "workspace-member".into(),
        binding(root.path())?,
        &config,
        Duration::ZERO,
    );
    let author = command_author(&owner);
    let projection = ToolProjection::prepare(
        &command::definition(author.definition())?,
        JsonInput::Object,
        false,
    )?;
    assert_eq!(projection.declaration().tool_id, "anywork_exec");
    let exec = Arc::new(command::Exec {
        author,
        processes: owner.commands.clone(),
    });

    for action in ["write", "close"] {
        let allow_start = CancellationToken::new();
        let pipe_waiting = CancellationToken::new();
        let invoke = |call_id: String, arguments: Value, starting: bool, first_pipe: bool| {
            let (owner, exec, projection) = (owner.clone(), exec.clone(), projection.clone());
            let (allow_start, pipe_waiting) = (allow_start.clone(), pipe_waiting.clone());
            async move {
                let ProjectedInput::Json(arguments) =
                    projection.decode(arguments.as_object().context("ACP arguments")?.clone())?
                else {
                    anyhow::bail!("anywork_exec requires a JSON object");
                };
                let outcome = owner
                    .invoke(
                        context(&call_id)?,
                        TOOL_EXEC.into(),
                        OpaquePayload::new("application/json", 1, arguments)?,
                        InvocationPolicy {
                            domain: OperationDomain::Command,
                            authorization: None,
                        },
                        move |input, invocation| async move {
                            if starting {
                                tokio::select! {
                                    () = invocation.cancellation.cancelled() => {
                                        return Err(ToolError::new(ThreadError::Cancelled));
                                    }
                                    () = allow_start.cancelled() => {}
                                }
                            }
                            let run = exec.execute(input, invocation);
                            tokio::pin!(run);
                            if first_pipe {
                                let first = futures::poll!(run.as_mut());
                                pipe_waiting.cancel();
                                if first.is_ready() {
                                    return Err(ToolError::new(std::io::Error::other(
                                        "first stdin action did not wait for registration",
                                    )));
                                }
                            }
                            let output = data_output(run.await?)?;
                            Ok(host_result(Ok(output)))
                        },
                    )
                    .await?;
                let HostCallOutcome::Accepted(call) = outcome else {
                    anyhow::bail!("ACP operation was not admitted");
                };
                Ok::<_, anyhow::Error>(call)
            }
        };
        let complete = |id: String| {
            let owner = owner.clone();
            async move {
                owner.wait_task(&id, CancellationToken::new()).await?;
                let call = owner
                    .get_call(&id, CancellationToken::new())
                    .await?
                    .context("original ACP operation")?;
                let HostCallState::Complete(result) = call.state else {
                    anyhow::bail!(
                        "ACP operation did not complete successfully: {:?}",
                        call.state
                    );
                };
                ensure!(!result.is_error, "ACP operation failed: {result:?}");
                Ok::<_, anyhow::Error>(result)
            }
        };
        let exercise = tokio::time::timeout(Duration::from_secs(10), async {
            let start = invoke(
                format!("{action}-start"),
                json!({"command":"cat; printf done","interactive":true}),
                true,
                false,
            )
            .await?;
            ensure!(matches!(start.state, HostCallState::Pending));
            let pid = start.call_id;
            ensure!(owner.commands.process_metadata(&pid).await.is_none());
            let first_args = if action == "write" {
                json!({"action":"write","pid":pid,"data":"original input\n"})
            } else {
                json!({"action":"close","pid":pid})
            };
            let pipe = invoke(format!("{action}-first-pipe"), first_args, false, true).await?;
            pipe_waiting.cancelled().await;
            ensure!(matches!(pipe.state, HostCallState::Pending));
            ensure!(owner.commands.process_metadata(&pid).await.is_none());
            allow_start.cancel();
            let first = complete(pipe.call_id).await?;
            let expected_stdout = if action == "write" {
                assert_eq!(
                    first.result.data().context("write receipt")?["writtenBytes"],
                    15
                );
                let eof = invoke(
                    "write-followed-by-eof".into(),
                    json!({"action":"close","pid":pid}),
                    false,
                    false,
                )
                .await?;
                assert_eq!(
                    complete(eof.call_id)
                        .await?
                        .result
                        .data()
                        .context("EOF receipt")?["closed"],
                    true
                );
                "original input\ndone"
            } else {
                assert_eq!(first.result.data().context("EOF receipt")?["closed"], true);
                "done"
            };
            let command = complete(pid.clone()).await?;
            let result = command.result.data().context("original command result")?;
            assert_eq!(result["pid"], pid);
            assert_eq!(result["stdout"], expected_stdout);
            assert_eq!(result["code"], 0);
            Ok::<_, anyhow::Error>(())
        })
        .await;
        allow_start.cancel();
        if let Err(error) = exercise
            .context("ACP pipe operation did not settle")
            .and_then(|result| result)
        {
            owner.close().await?;
            return Err(error);
        }
    }
    owner.tasks.stop_admission();
    owner.tasks.join().await;
    let entries = owner.commands.ps(None, None).await?;
    owner.close().await?;
    ensure!(
        entries.is_empty(),
        "archived ACP results left physical entries: {entries:?}"
    );
    Ok(())
}

#[tokio::test]
async fn failed_acp_result_archive_keeps_original_process_until_retry_stores_it() -> Result<()> {
    use crate::studio::runtime::acp_host_mcp::host_result;
    use pl_agent_tool::Tool;

    let root = tempfile::tempdir()?;
    let mut config = StudioConfig::default_config()?;
    config.runtime.permission_mode = crate::approval::PermissionMode::FullAccess;
    let owner = WorkspaceTools::new_with_handoff(
        "workspace-member".into(),
        binding(root.path())?,
        &config,
        Duration::ZERO,
    );
    let author = command_author(&owner);
    let resources = root.path().join("resources");
    let parked = root.path().join("parked-resources");
    let command = match owner.binding.environment.shell {
        ShellDialect::Bash | ShellDialect::Sh => "printf stdout; printf stderr >&2",
        ShellDialect::Pwsh | ShellDialect::PowerShell => {
            "[Console]::Out.Write('stdout'); [Console]::Error.Write('stderr')"
        }
        ShellDialect::Cmd => r#"<nul set /p "=stdout"&<nul set /p "=stderr" 1>&2&exit /b 0"#,
    };
    let exercise = async {
        let outcome = owner
            .clone()
            .invoke(
                context("acp-command-archive-retry")?,
                TOOL_EXEC.into(),
                OpaquePayload::new(
                    "application/json",
                    1,
                    json!({"command":command}).to_string(),
                )?,
                InvocationPolicy {
                    domain: OperationDomain::Command,
                    authorization: None,
                },
                {
                    let (resources, parked) = (resources.clone(), parked.clone());
                    move |input, invocation| async move {
                        let output = author.execute(input, invocation).await?;
                        // The two captures succeeded. Block just the subsequent HostResult archive.
                        std::fs::rename(&resources, &parked).map_err(ToolError::new)?;
                        std::fs::write(&resources, b"blocked result archive")
                            .map_err(ToolError::new)?;
                        Ok(host_result(Ok(output)))
                    }
                },
            )
            .await?;
        let HostCallOutcome::Accepted(call) = outcome else {
            anyhow::bail!("ACP command was not admitted");
        };
        let pid = call.call_id;
        owner.wait_task(&pid, CancellationToken::new()).await?;
        owner.tasks.stop_admission();
        owner.tasks.join().await;
        let pending = owner
            .query_task(&pid, Some(0), CancellationToken::new())
            .await?
            .context("original ACP task")?;
        ensure!(
            pending.archive_error.is_some(),
            "expected the result archive to fail"
        );
        ensure!(
            owner.commands.process_metadata(&pid).await.is_some(),
            "pending result lost its original process"
        );
        let (original, _) = read_pages(&owner, &pid).await?;
        assert!(owner.close().await.is_err());
        ensure!(
            owner.commands.process_metadata(&pid).await.is_some(),
            "failed retry lost its original process"
        );

        std::fs::remove_file(&resources)?;
        std::fs::rename(&parked, &resources)?;
        owner.retry_result_archives().await?;
        owner.retry_result_archives().await?;
        assert!(owner.commands.ps(None, None).await?.is_empty());
        let (archived, result) = read_pages(&owner, &pid).await?;
        assert_eq!(archived, original);
        let saved = serde_json::from_value::<HostResult>(result)?.result;
        assert_eq!(
            saved.data().context("original command receipt")?["pid"],
            pid
        );
        let references = pl_tool::exec::saved_command_resources(saved.details())?;
        assert_eq!(references.len(), 2);
        for (reference, expected) in references.into_iter().zip([b"stdout", b"stderr"]) {
            let bytes = owner
                .binding
                .store
                .read(reference, CancellationToken::new())
                .await?;
            assert_eq!(&*bytes, expected);
        }
        Ok::<_, anyhow::Error>(())
    };
    let result = tokio::time::timeout(Duration::from_secs(10), exercise).await;
    if parked.exists() {
        if resources.is_file() {
            std::fs::remove_file(&resources)?;
        }
        std::fs::rename(&parked, &resources)?;
    }
    let closed = owner.close().await;
    result??;
    closed
}

#[tokio::test]
async fn fast_failed_tool_keeps_partial_output_and_the_old_paged_receipt() -> Result<()> {
    let root = tempfile::tempdir()?;
    let binding = binding(root.path())?;
    let config = StudioConfig::default_config()?;
    let owner = WorkspaceTools::new_with_handoff(
        "workspace-member".into(),
        binding.clone(),
        &config,
        Duration::from_secs(10),
    );
    let text = "例".repeat(3500);
    let expected = json!({"stdout": text, "exitCode": 23});
    let observed = expected.clone();
    let (input, policy) = input();
    let outcome = owner
        .clone()
        .invoke(
            context("fast-call")?,
            TOOL_EXEC.into(),
            input,
            policy,
            move |_, invocation| async move {
                let tasks = invocation.tasks.expect("workspace execution task access");
                assert_eq!(tasks.current_receipt().as_deref(), Some("task:fast-call"));
                let task = tasks.get("task:fast-call")?;
                assert_eq!(task.call_id, "fast-call");
                assert_eq!(task.tool_id, TOOL_EXEC);
                Err(
                    ToolError::new(std::io::Error::other("original execution failure"))
                        .with_output(ToolOutput::json(observed)),
                )
            },
        )
        .await?;
    let HostCallOutcome::Accepted(call) = outcome else {
        anyhow::bail!("fast completion must retain the accepted identity");
    };
    assert_eq!(call.call_id, "task:fast-call");
    assert!(call.updated_at >= call.created_at);
    let HostCallState::Complete(reply) = call.state else {
        anyhow::bail!("tool failure still has its original result");
    };
    assert!(reply.is_error);
    assert_eq!(reply.result.data(), Some(&expected));
    assert!(reply.result.content().iter().any(
        |content| matches!(content, HostContent::Text(text) if text == "original execution failure")
    ));

    let status_only = owner
        .query_task(&call.call_id, None, CancellationToken::new())
        .await?
        .context("status-only observation")?;
    assert_eq!(status_only.task.status, TaskStatus::Failed);
    assert_eq!(status_only.task.tool_id, TOOL_EXEC);
    assert!(status_only.result.is_none());
    let listed = owner.list_tasks();
    assert_eq!(listed[0].task_id, call.call_id);
    assert_eq!(listed[0].tool_id, status_only.task.tool_id);
    let (joined, old_result) = read_pages(&owner, &call.call_id).await?;
    assert!(joined.len() > 8192);
    assert_eq!(old_result, serde_json::to_value(&reply)?);
    let inside_unicode = joined.find('例').context("original UTF-8 result")? + 1;
    assert!(
        owner
            .query_task(
                &call.call_id,
                Some(inside_unicode),
                CancellationToken::new()
            )
            .await
            .err()
            .context("cursor should reject a split code point")?
            .to_string()
            .contains("invalid UTF-8 result cursor")
    );

    owner.close().await?;
    assert!(
        !owner
            .task_status(&call.call_id)
            .context("closed owner's terminal task")?
            .cancel_requested
    );
    let archived = root
        .path()
        .join("resources")
        .read_dir()?
        .next()
        .transpose()?
        .context("durably archived result")?;
    assert!(archived.file_type()?.is_file());
    let reopened = WorkspaceTools::new("workspace-member".into(), binding, &config);
    assert!(reopened.list_tasks().is_empty());
    assert!(
        reopened
            .get_call(&call.call_id, CancellationToken::new())
            .await?
            .is_none()
    );
    reopened.close().await?;

    std::fs::remove_file(archived.path())?;
    assert!(matches!(
        owner
            .get_call(&call.call_id, CancellationToken::new())
            .await?
            .context("call identity survives storage loss")?
            .state,
        HostCallState::Failed(HostError::ResultUnavailable)
    ));
    assert_eq!(
        owner
            .query_task(&call.call_id, None, CancellationToken::new())
            .await?
            .context("status survives storage loss")?
            .task
            .status,
        TaskStatus::Failed
    );
    Ok(())
}

#[tokio::test]
async fn slow_same_name_calls_keep_original_owners_and_explicit_cancellation_is_local() -> Result<()>
{
    let root = tempfile::tempdir()?;
    let owner = WorkspaceTools::new_with_handoff(
        "workspace-member".into(),
        binding(root.path())?,
        &StudioConfig::default_config()?,
        Duration::ZERO,
    );
    let cancelled = context("slow-cancelled")?;
    let observers = cancelled.cancellation.clone();
    let (args, policy) = input();
    let (ready, started) = oneshot::channel();
    let first = owner
        .clone()
        .invoke(
            cancelled,
            "same_name".into(),
            args,
            policy,
            |_, invocation| async move {
                let _ = ready.send(());
                invocation.cancellation.cancelled().await;
                Err(
                    ToolError::new(ThreadError::Cancelled).with_output(ToolOutput::json(
                        json!({"stdout": "confirmed-before-cancel"}),
                    )),
                )
            },
        )
        .await?;
    let HostCallOutcome::Accepted(first) = first else {
        anyhow::bail!("expected a slow accepted call");
    };
    assert_eq!(first.call_id, "task:slow-cancelled");
    assert!(matches!(first.state, HostCallState::Pending));
    tokio::time::timeout(Duration::from_secs(5), started).await??;
    observers.cancel();
    assert!(
        !owner
            .task_status(&first.call_id)
            .context("original task")?
            .cancel_requested
    );

    let (args, policy) = input();
    let (release, blocked) = oneshot::channel();
    let second = owner
        .clone()
        .invoke(
            context("slow-completed")?,
            "same_name".into(),
            args,
            policy,
            move |_, _| async move {
                blocked.await.map_err(ToolError::new)?;
                Ok(HostResult::json(json!({"outcome": "completed"}), false))
            },
        )
        .await?;
    let HostCallOutcome::Accepted(second) = second else {
        anyhow::bail!("expected another slow accepted call");
    };
    assert_eq!(second.call_id, "task:slow-completed");
    assert!(matches!(second.state, HostCallState::Pending));
    let listed = owner.list_tasks();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|task| task.tool_id == "same_name"));
    assert_eq!(
        owner.cancel_task(&first.call_id),
        Some(TaskCancellationReceipt::Requested)
    );
    let wait = owner.wait_task(&first.call_id, CancellationToken::new());
    tokio::time::timeout(Duration::from_secs(5), wait).await??;
    let first = owner
        .get_call(&first.call_id, CancellationToken::new())
        .await?
        .context("cancelled call receipt")?;
    let HostCallState::Cancelled {
        partial_result: Some(partial),
    } = first.state
    else {
        anyhow::bail!("cancelled task lost its captured partial result");
    };
    assert!(partial.is_error);
    assert_eq!(
        partial.result.data(),
        Some(&json!({"stdout": "confirmed-before-cancel"}))
    );
    assert_eq!(
        owner.cancel_task(&first.call_id),
        Some(TaskCancellationReceipt::AlreadyFinished)
    );
    ensure!(
        !owner
            .task_status(&second.call_id)
            .context("second task")?
            .cancel_requested
    );
    assert_eq!(owner.cancel_task("task:foreign"), None);
    release
        .send(())
        .expect("second tool still owns its execution");
    let wait = owner.wait_task(&second.call_id, CancellationToken::new());
    tokio::time::timeout(Duration::from_secs(5), wait).await??;
    let (_, value) = read_pages(&owner, &second.call_id).await?;
    assert_eq!(
        value["result"]["data"]["value"],
        json!({"outcome": "completed"})
    );
    owner.close().await?;
    Ok(())
}
