//! Admission and observation of the original workspace execution.

use super::{InvocationPolicy, TaskPort, WorkspaceTools, task_contract};
use any_agent::{
    context::{OpaquePayload, ResourceReader, ResourceReference},
    thread::{ThreadError, cold::OutputStorageFault, task::TaskStatus},
    tool::{
        opaque::ToolError,
        task::{ExecutionError, ExecutionIdentity, ExecutionSnapshot, TaskCancellationReceipt},
    },
};
use pl_studio_mcp::{HostCall, HostCallOutcome, HostCallState, HostContent, HostError, HostResult};
use pl_tool::{
    collaboration::control::{AgentCallContext, ControlError},
    command::CommandTerminalHandoff,
    invocation::{CommandTaskAccess, WorkspaceInvocation},
};
use std::{
    future::Future,
    sync::{Arc, PoisonError},
    time::SystemTime,
};
use task_contract::TaskStatusView;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

type TaskResult = Result<Arc<Completion>, ExecutionError>;

struct TransferProgressRegistration<'a> {
    owner: &'a WorkspaceTools,
    task_id: &'a str,
}

impl<'a> TransferProgressRegistration<'a> {
    fn new(owner: &'a WorkspaceTools, task_id: &'a str) -> Self {
        owner
            .transfer_progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(task_id.to_owned(), None);
        Self { owner, task_id }
    }
}

impl Drop for TransferProgressRegistration<'_> {
    fn drop(&mut self) {
        self.owner
            .transfer_progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.task_id);
    }
}

pub(super) struct Completion {
    status: TaskStatus,
    finished_at: SystemTime,
    archive: Mutex<Archive>,
    archive_error: Option<String>,
    process_handoff: std::sync::Mutex<Option<CommandTerminalHandoff>>,
}

impl Completion {
    fn acknowledge_process_archive(&self) {
        let handoff = self
            .process_handoff
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handoff) = handoff {
            handoff.acknowledge();
        }
    }

    fn published(&self) {
        if self.archive_error.is_none() {
            self.acknowledge_process_archive();
        }
    }
}

#[derive(Clone)]
enum Archive {
    Stored(ResourceReference),
    Pending(Arc<[u8]>),
}

pub(super) fn status(result: Option<&TaskResult>) -> TaskStatus {
    match result {
        None => TaskStatus::Running,
        Some(Ok(completion)) => completion.status,
        Some(Err(_)) => TaskStatus::Failed,
    }
}

impl WorkspaceTools {
    pub(super) async fn invoke<F, Fut>(
        self: Arc<Self>,
        context: AgentCallContext,
        name: String,
        input: OpaquePayload,
        policy: InvocationPolicy,
        operation: F,
    ) -> Result<HostCallOutcome, ControlError>
    where
        F: FnOnce(OpaquePayload, WorkspaceInvocation) -> Fut + Send + 'static,
        Fut: Future<Output = Result<HostResult, ToolError>> + Send + 'static,
    {
        let observer = context.cancellation;
        if observer.is_cancelled() {
            return Err(ControlError::Closed);
        }
        let identity = ExecutionIdentity::new(context.call_id.clone(), name.clone());
        let task_id = identity.task_id.clone();
        // The owner cancels unfinished entries on close. Completed receipts keep their observed
        // cancellation flag even when the owner is subsequently closed.
        let cancellation = CancellationToken::new();
        let task_port = Arc::new(TaskPort {
            owner: Arc::downgrade(&self),
            current: task_id.clone(),
            authorization: policy.authorization,
            cancellation: cancellation.clone(),
        });
        let invocation = WorkspaceInvocation {
            owner_id: self.thread_id.clone(),
            call_id: context.call_id,
            cancellation: cancellation.clone(),
            grant: Default::default(),
            tasks: Some(task_port.clone()),
        };
        let owner = self.clone();
        let work = async move {
            let mut invocation = invocation;
            let output = async {
                let _progress_cleanup = matches!(policy.domain, super::OperationDomain::Transfer)
                    .then(|| TransferProgressRegistration::new(&owner, &task_port.current));
                task_port.validate_execution().await?;
                invocation.grant = owner.authorize(&name, &input, policy.domain).await?;
                task_port.validate_execution().await?;
                operation(input, invocation).await
            }
            .await;
            owner.complete(&name, &task_port.current, output).await
        };
        let created_at = SystemTime::now();
        let lease = {
            let mut times = self
                .admitted_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let lease = self
                .tasks
                .start_with_publication(identity, cancellation, work, Completion::published)
                .map_err(ControlError::service)?;
            times.insert(task_id.clone(), created_at);
            lease
        };
        let result = tokio::select! {
            biased;
            result = lease.wait() => Some(result),
            () = observer.cancelled() => return Err(ControlError::Closed),
            () = tokio::time::sleep(self.foreground_handoff_timeout) => None,
        };
        let call = self
            .call(task_id, created_at, result, observer)
            .await
            .map_err(ControlError::service)?;
        Ok(HostCallOutcome::Accepted(call))
    }

    async fn complete(
        &self,
        tool_id: &str,
        task_id: &str,
        output: Result<HostResult, ToolError>,
    ) -> Completion {
        let (status, reply) = match output {
            Ok(reply) => (TaskStatus::Succeeded, reply),
            Err(error) => {
                if let Some(fault) = error.source.downcast_ref::<OutputStorageFault>() {
                    self.record_fault(Arc::new(fault.clone()));
                }
                let status = if matches!(
                    error.source.downcast_ref::<ThreadError>(),
                    Some(ThreadError::Cancelled)
                ) {
                    TaskStatus::Cancelled
                } else {
                    TaskStatus::Failed
                };
                (status, super::super::acp_host_mcp::host_result(Err(error)))
            }
        };
        let process_handoff = if tool_id == pl_tool::exec::TOOL_EXEC {
            self.commands
                .prepare_terminal_handoff(task_id, reply.result.data(), reply.result.details())
                .await
        } else {
            None
        };
        // The same original HostResult is read on direct return and through either query protocol.
        let bytes: Arc<[u8]> = serde_json::to_vec(&reply).expect("JSON host result").into();
        let (archive, archive_error) = match self
            .binding
            .store
            .retain_bytes(bytes.clone(), "application/json")
            .await
        {
            Ok(reference) => (Archive::Stored(reference), None),
            Err(error) => (Archive::Pending(bytes), Some(error.to_string())),
        };
        Completion {
            status: if archive_error.is_some() {
                TaskStatus::Failed
            } else {
                status
            },
            finished_at: SystemTime::now(),
            archive: Mutex::new(archive),
            archive_error,
            process_handoff: std::sync::Mutex::new(process_handoff),
        }
    }

    pub(in crate::studio::runtime) fn list_tasks(&self) -> Vec<TaskStatusView> {
        self.tasks
            .list()
            .into_iter()
            .map(|task| {
                let result = if task.finished {
                    self.lookup_result(&task.identity.task_id)
                } else {
                    None
                };
                view(task, result.as_ref())
            })
            .collect()
    }

    pub(in crate::studio::runtime) fn task_status(&self, task_id: &str) -> Option<TaskStatusView> {
        let (task, lease) = self.tasks.get(task_id).ok()?;
        Some(view(task, lease.result().as_ref()))
    }

    pub(in crate::studio::runtime) async fn get_call(
        &self,
        task_id: &str,
        cancellation: CancellationToken,
    ) -> Result<Option<HostCall>, HostError> {
        let Some(created_at) = self
            .admitted_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(task_id)
            .copied()
        else {
            return Ok(None);
        };
        let (_, lease) = self
            .tasks
            .get(task_id)
            .map_err(|_| HostError::ResultUnavailable)?;
        self.call(task_id.to_owned(), created_at, lease.result(), cancellation)
            .await
            .map(Some)
    }

    pub(in crate::studio::runtime) fn cancel_task(
        &self,
        task_id: &str,
    ) -> Option<TaskCancellationReceipt> {
        self.tasks.cancel(task_id).ok()
    }

    pub(in crate::studio::runtime) async fn wait_task(
        &self,
        task_id: &str,
        cancellation: CancellationToken,
    ) -> Result<(), HostError> {
        let (_, lease) = self
            .tasks
            .get(task_id)
            .map_err(|_| HostError::InvalidRequest)?;
        tokio::select! {
            _ = lease.wait() => Ok(()), // An execution panic is terminal too.
            () = cancellation.cancelled() => Err(HostError::Closed),
        }
    }

    pub(in crate::studio::runtime) async fn query_task(
        &self,
        task_id: &str,
        result_cursor: Option<usize>,
        cancellation: CancellationToken,
    ) -> anyhow::Result<Option<task_contract::QueryOutput>> {
        let Ok((task, lease)) = self.tasks.get(task_id) else {
            return Ok(None);
        };
        let result = lease.result();
        let transfer_progress = if result.is_none() {
            self.transfer_progress
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(task_id)
                .cloned()
                .flatten()
        } else {
            None
        };
        let output_repairs = self
            .repairs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|repair| repair.call_id == task.identity.call_id)
            .map(task_contract::RepairView::from)
            .collect();
        let task = view(task, result.as_ref());
        let (result, archive_error) = match (result_cursor, result) {
            (Some(start), Some(result)) => {
                let completion = result?;
                let bytes = self.result_bytes(&completion, cancellation).await?;
                (
                    Some(task_contract::result_page(&bytes, start)?),
                    completion.archive_error.clone(),
                )
            }
            _ => (None, None),
        };
        Ok(Some(task_contract::QueryOutput {
            task,
            transfer_progress,
            result,
            archive_error,
            output_repairs,
        }))
    }

    fn lookup_result(&self, task_id: &str) -> Option<TaskResult> {
        self.tasks.get(task_id).ok()?.1.result()
    }

    async fn call(
        &self,
        task_id: String,
        created_at: SystemTime,
        result: Option<TaskResult>,
        cancellation: CancellationToken,
    ) -> Result<HostCall, HostError> {
        if cancellation.is_cancelled() {
            return Err(HostError::Closed);
        }
        let (state, updated_at) = match result {
            None => (HostCallState::Pending, created_at),
            Some(Err(_)) => (
                HostCallState::Failed(HostError::ResultUnavailable),
                created_at,
            ),
            Some(Ok(completion)) => {
                let result = self
                    .result_bytes(&completion, cancellation)
                    .await
                    .and_then(|bytes| {
                        serde_json::from_slice::<HostResult>(&bytes)
                            .map_err(|_| HostError::ResultUnavailable)
                    });
                let state = match result {
                    Err(HostError::ResultUnavailable) => {
                        HostCallState::Failed(HostError::ResultUnavailable)
                    }
                    Err(error) => return Err(error),
                    Ok(mut reply) => {
                        if let Some(error) = &completion.archive_error {
                            reply.result = reply.result.with_appended_content(HostContent::Text(format!(
                                "Result archive failed for task {task_id}: {error}. The observed result remains available from anywork_get_tool_task."
                            )));
                            reply.is_error = true;
                        }
                        if completion.status == TaskStatus::Cancelled {
                            HostCallState::Cancelled {
                                partial_result: Some(reply),
                            }
                        } else {
                            HostCallState::Complete(reply)
                        }
                    }
                };
                (state, completion.finished_at.max(created_at))
            }
        };
        let format_time = crate::format_export_utc_rfc3339;
        Ok(HostCall {
            call_id: task_id,
            created_at: format_time(created_at),
            updated_at: format_time(updated_at),
            ttl_ms: None,
            poll_interval_ms: None,
            state,
        })
    }

    async fn result_bytes(
        &self,
        completion: &Completion,
        cancellation: CancellationToken,
    ) -> Result<Arc<[u8]>, HostError> {
        if cancellation.is_cancelled() {
            return Err(HostError::Closed);
        }
        let archive = completion.archive.lock().await.clone();
        match archive {
            Archive::Stored(reference) => self
                .binding
                .store
                .read(reference, cancellation.clone())
                .await
                .map_err(|_| {
                    if cancellation.is_cancelled() {
                        HostError::Closed
                    } else {
                        HostError::ResultUnavailable
                    }
                }),
            Archive::Pending(bytes) => Ok(bytes),
        }
    }

    pub(super) async fn retry_result_archives(&self) -> anyhow::Result<()> {
        for task in self.tasks.list() {
            if let Some(Ok(completion)) = self.lookup_result(&task.identity.task_id) {
                let mut archive = completion.archive.lock().await;
                if let Archive::Pending(bytes) = &*archive {
                    let reference = self
                        .binding
                        .store
                        .retain_bytes(bytes.clone(), "application/json")
                        .await?;
                    *archive = Archive::Stored(reference);
                    drop(archive);
                    completion.acknowledge_process_archive();
                }
            }
        }
        Ok(())
    }
}

fn view(task: ExecutionSnapshot, result: Option<&TaskResult>) -> TaskStatusView {
    TaskStatusView {
        task_id: task.identity.task_id,
        tool_id: task.identity.tool_id,
        status: status(result),
        cancel_requested: task.cancel_requested,
    }
}

#[cfg(test)]
mod tests;
