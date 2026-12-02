use super::*;
use crate::{
    config::StudioConfig, resource_store::FileResourceStore,
    studio::runtime::acp_workspace_tools::OperationDomain,
    studio::thread_factory::PreparedAcpWorkspace,
};
use any_agent::tool::ToolOutput;
use anyhow::{Context, Result, ensure};
use pl_tool::{
    command::WorkspaceExecutionBinding,
    environment::ExecutionEnvironment,
    exec::TOOL_EXEC,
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
