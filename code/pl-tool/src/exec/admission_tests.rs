//! Author-boundary tests. Core approval and reliable Owner registration are tested by Core.
use super::*;
use crate::{
    command::{CommandProcessLimits, CommandProcessManager, ExecutorCommandBackend},
    execution_domain::{ExecutionDomainLease, ThreadExecutionDomains},
    invocation::{CommandTask, CommandTaskAccess, WorkspaceInvocation},
    workspace::{AgentWorkspace, ToolWorkspace},
};
use any_agent::{
    context::{OpaquePayload, ResourceReference},
    thread::cold::OutputStorageFault,
    tool::opaque::{ProcessBootstrap, ToolError},
};
use futures::future::BoxFuture;
use pl_agent_tool::Tool;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct TaskPort {
    pid: &'static str,
    native: bool,
    bootstrap: Mutex<Option<ProcessBootstrap>>,
}
impl CommandTaskAccess for TaskPort {
    fn requires_process_bootstrap(&self) -> bool {
        self.native
    }
    fn take_process_bootstrap(&self) -> Option<ProcessBootstrap> {
        self.bootstrap.lock().unwrap().take()
    }
    fn current_receipt(&self) -> Option<String> {
        Some(self.pid.into())
    }
    fn get(&self, _: &str) -> Result<CommandTask, ToolError> {
        Err(ToolError::new(
            any_agent::thread::ThreadError::TaskNotAvailable,
        ))
    }
    fn validate_execution(&self) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async { Ok(()) })
    }
    fn wait_until_unavailable<'a>(
        &'a self,
        _: &'a str,
    ) -> BoxFuture<'a, Result<CommandTask, ToolError>> {
        Box::pin(std::future::pending())
    }
    fn report_output(
        &self,
        _: any_agent::model::ToolProgressUpdate,
    ) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async { Ok(()) })
    }
    fn report_storage_fault(
        &self,
        _: Arc<OutputStorageFault>,
    ) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Debug)]
struct RawArchive;
impl CommandOutputArchive for RawArchive {
    async fn retain(
        &self,
        _: &str,
        snapshot: &crate::command::CommandOutputSnapshot,
        stream: crate::command::CommandCaptureStream,
    ) -> Result<ResourceReference, ToolError> {
        let path = match stream {
            crate::command::CommandCaptureStream::Stdout => &snapshot.capture_file,
            crate::command::CommandCaptureStream::Stderr => &snapshot.stderr_capture_file,
        };
        let bytes = std::fs::read(path).map_err(ToolError::new)?;
        ResourceReference::new(
            path.to_string_lossy().into_owned(),
            any_agent::context::content_hash(&bytes),
            bytes.len() as u64,
            "application/octet-stream".into(),
        )
        .map_err(ToolError::new)
    }
}

fn invocation(port: Arc<TaskPort>, cancellation: CancellationToken) -> WorkspaceInvocation {
    WorkspaceInvocation {
        owner_id: "thread".into(),
        call_id: "author-call".into(),
        cancellation,
        grant: Default::default(),
        tasks: Some(port),
    }
}

#[tokio::test]
async fn native_author_consumes_original_capacity_and_target_while_acp_shares_its_ledger()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let backend = Arc::new(ExecutorCommandBackend::local(root.path())?);
    let workspace = ToolWorkspace::new(AgentWorkspace::local(root.path()));
    let domains = Arc::new(ThreadExecutionDomains::single(
        workspace.clone(),
        ExecutionDomainLease::new(backend.binding(), "local", None).with_commands(
            backend.clone(),
            backend.environment().shell,
            Arc::new(RawArchive),
        ),
        "original",
        Some("local".into()),
    ));
    let manager = Arc::new(CommandProcessManager::with_limits(CommandProcessLimits {
        total: Some(1),
        ..Default::default()
    }));
    let target = Arc::new(domains.command(None)?);
    let prepared = manager.prepare_bound_task(target.clone(), "thread", "pid:author")?;
    let port = Arc::new(TaskPort {
        pid: "pid:author",
        native: true,
        bootstrap: Mutex::new(Some(ProcessBootstrap::new("workspace".into(), prepared))),
    });
    let acp = ThreadExecTool::from_process_manager(manager.clone(), domains, exec_definition());
    let args = OpaquePayload::new(
        "application/json",
        1,
        serde_json::json!({"command":"printf ok"}).to_string(),
    )?;
    let rejected = acp
        .execute(
            args.clone(),
            invocation(
                Arc::new(TaskPort {
                    pid: "pid:acp",
                    native: false,
                    bootstrap: Mutex::new(None),
                }),
                CancellationToken::new(),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(
        rejected.observed_output().unwrap().data().unwrap()["error"]["code"],
        "capacity_unavailable"
    );
    // A refreshed catalog lacks command capability. The admitted Native process must
    // still consume its original lease rather than looking up this newer catalog.
    let refreshed = Arc::new(ThreadExecutionDomains::single(
        workspace,
        ExecutionDomainLease::new(backend.binding(), "local", None),
        "refreshed",
        Some("local".into()),
    ));
    let native =
        ThreadExecTool::from_process_manager(manager.clone(), refreshed, exec_definition());
    let outcome = native
        .execute(args, invocation(port.clone(), CancellationToken::new()))
        .await;
    // Keep the same TaskPort alive: successful execute must leave no unclaimed token.
    assert!(port.bootstrap.lock().unwrap().is_none());
    let replacement = manager.prepare_bound_task(target, "thread", "pid:replacement");
    let released = replacement.is_ok();
    drop(replacement);
    manager.close().await;
    backend.executor().close().await?;
    let output = outcome?;
    assert_eq!(output.data().unwrap()["pid"], "pid:author");
    assert_eq!(output.data().unwrap()["stdout"], "ok");
    assert_eq!(output.data().unwrap()["code"], 0);
    assert!(
        released,
        "author completion must release the real physical slot"
    );
    Ok(())
}

#[tokio::test]
async fn native_author_rejects_missing_bootstrap_and_cancellation_releases_consumed_bootstrap()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let backend = Arc::new(ExecutorCommandBackend::local(root.path())?);
    let domains = Arc::new(ThreadExecutionDomains::single(
        ToolWorkspace::new(AgentWorkspace::local(root.path())),
        ExecutionDomainLease::new(backend.binding(), "local", None).with_commands(
            backend.clone(),
            backend.environment().shell,
            Arc::new(RawArchive),
        ),
        "original",
        Some("local".into()),
    ));
    let manager = Arc::new(CommandProcessManager::with_limits(CommandProcessLimits {
        total: Some(1),
        ..Default::default()
    }));
    let target = Arc::new(domains.command(None)?);
    let author = ThreadExecTool::from_process_manager(manager.clone(), domains, exec_definition());
    let args = OpaquePayload::new(
        "application/json",
        1,
        serde_json::json!({"command":"touch forbidden"}).to_string(),
    )?;
    let missing = author
        .execute(
            args.clone(),
            invocation(
                Arc::new(TaskPort {
                    pid: "pid:author",
                    native: true,
                    bootstrap: Mutex::new(None),
                }),
                CancellationToken::new(),
            ),
        )
        .await;
    assert!(matches!(
        missing
            .unwrap_err()
            .source
            .downcast_ref::<any_agent::thread::ThreadError>(),
        Some(any_agent::thread::ThreadError::TaskNotAvailable)
    ));
    let prepared = manager.prepare_bound_task(target.clone(), "thread", "pid:author")?;
    let port = Arc::new(TaskPort {
        pid: "pid:author",
        native: true,
        bootstrap: Mutex::new(Some(ProcessBootstrap::new("workspace".into(), prepared))),
    });
    let cancel = CancellationToken::new();
    cancel.cancel();
    let rejected = author.execute(args, invocation(port.clone(), cancel)).await;
    let replacement = manager.prepare_bound_task(target, "thread", "pid:replacement");
    let released = replacement.is_ok();
    drop(replacement);
    manager.close().await;
    backend.executor().close().await?;
    let error = rejected.unwrap_err();
    assert_eq!(
        error.observed_output().unwrap().data().unwrap()["error"]["code"],
        "cancelled"
    );
    assert!(port.bootstrap.lock().unwrap().is_none());
    assert!(released);
    assert!(!root.path().join("forbidden").exists());
    Ok(())
}
