//! Actual workspace invocation facts, independent of a Native Turn or ACP transport.
use any_agent::{
    thread::cold::OutputStorageFault,
    tool::{execution_policy::ExecutionGrant, opaque::ToolError},
};
use futures::future::BoxFuture;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct WorkspaceInvocation {
    pub owner_id: String,
    pub call_id: String,
    pub cancellation: CancellationToken,
    pub grant: ExecutionGrant,
    pub tasks: Option<Arc<dyn CommandTaskAccess>>,
}

#[derive(Debug, Clone)]
pub struct CommandTask {
    pub task_id: String,
    pub call_id: String,
    pub tool_id: String,
    pub status: any_agent::thread::task::TaskStatus,
    pub cancel_requested: bool,
}

/// Receipt resolution and optional owner observation hooks, not a command scheduler.
pub trait CommandTaskAccess: std::fmt::Debug + Send + Sync {
    /// Whether this invocation must consume the Owner's one-shot process admission.
    fn requires_process_bootstrap(&self) -> bool {
        false
    }
    fn take_process_bootstrap(&self) -> Option<any_agent::tool::opaque::ProcessBootstrap> {
        None
    }
    fn is_nested(&self) -> bool {
        false
    }
    fn current_receipt(&self) -> Option<String>;
    fn get(&self, receipt: &str) -> Result<CommandTask, ToolError>;
    /// Rechecks the input caller after asynchronous startup readiness.
    fn validate_execution(&self) -> BoxFuture<'_, Result<(), ToolError>>;
    /// Observe termination or a cancellation request without granting task control.
    fn wait_until_unavailable<'a>(
        &'a self,
        receipt: &'a str,
    ) -> BoxFuture<'a, Result<CommandTask, ToolError>>;
    fn report_execution_metadata(
        &self,
        _execution: any_agent::model::ToolExecutionMetadata,
    ) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async { Ok(()) })
    }
    fn report_output(
        &self,
        update: any_agent::model::ToolProgressUpdate,
    ) -> BoxFuture<'_, Result<(), ToolError>>;
    fn report_storage_fault(
        &self,
        fault: Arc<OutputStorageFault>,
    ) -> BoxFuture<'_, Result<(), ToolError>>;
}

impl WorkspaceInvocation {
    pub(crate) async fn report_execution_metadata(
        &self,
        execution: any_agent::model::ToolExecutionMetadata,
    ) -> Result<(), ToolError> {
        if let Some(tasks) = &self.tasks {
            tasks.report_execution_metadata(execution).await?;
        }
        Ok(())
    }
}

impl From<any_agent::tool::opaque::CallContext> for WorkspaceInvocation {
    fn from(context: any_agent::tool::opaque::CallContext) -> Self {
        Self {
            owner_id: context.thread_id,
            call_id: context.call_id,
            cancellation: context.cancellation,
            grant: context.grant,
            tasks: context
                .tasks
                .map(|tasks| Arc::new(tasks) as Arc<dyn CommandTaskAccess>),
        }
    }
}

impl CommandTaskAccess for any_agent::thread::TaskAccess {
    fn requires_process_bootstrap(&self) -> bool {
        true
    }
    fn take_process_bootstrap(&self) -> Option<any_agent::tool::opaque::ProcessBootstrap> {
        any_agent::thread::TaskAccess::take_process_bootstrap(self)
    }
    fn validate_execution(&self) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async move {
            any_agent::thread::TaskAccess::validate_execution(self)
                .await
                .map_err(ToolError::new)
        })
    }
    fn is_nested(&self) -> bool {
        self.get(self.current_task_id())
            .is_ok_and(|task| task.parent_call_id.is_some())
    }
    fn wait_until_unavailable<'a>(
        &'a self,
        receipt: &'a str,
    ) -> BoxFuture<'a, Result<CommandTask, ToolError>> {
        Box::pin(async move {
            self.observe_task_stop(receipt)
                .await
                .map_err(ToolError::new)?;
            CommandTaskAccess::get(self, receipt)
        })
    }
    fn current_receipt(&self) -> Option<String> {
        self.list()
            .into_iter()
            .find(|task| task.id == self.current_task_id())
            .map(|task| task.id)
    }
    fn get(&self, receipt: &str) -> Result<CommandTask, ToolError> {
        let task = any_agent::thread::TaskAccess::get(self, receipt).map_err(ToolError::new)?;
        Ok(CommandTask {
            task_id: task.id,
            call_id: task.call_id,
            tool_id: task.tool_id,
            status: task.status,
            cancel_requested: task.cancel_requested,
        })
    }
    fn report_execution_metadata(
        &self,
        execution: any_agent::model::ToolExecutionMetadata,
    ) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async move {
            any_agent::thread::TaskAccess::report_execution_metadata(self, execution)
                .await
                .map_err(ToolError::new)
        })
    }
    fn report_output(
        &self,
        update: any_agent::model::ToolProgressUpdate,
    ) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async move {
            any_agent::thread::TaskAccess::report_output(self, update)
                .await
                .map_err(ToolError::new)
        })
    }
    fn report_storage_fault(
        &self,
        fault: Arc<OutputStorageFault>,
    ) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async move {
            self.report_output_storage_fault(fault)
                .await
                .map_err(ToolError::new)
        })
    }
}
