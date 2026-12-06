//! Command execution through the opaque Thread contract.
use std::{fmt, future::Future, sync::Arc};

use any_agent::context::{ContextContent, OpaquePayload, ResourceReference};
use any_agent::thread::cold::{
    ColdStoreError, OutputRepair, OutputRetryFuture, OutputRetryObligation, OutputRetryOutcome,
    OutputStorageFault, ProcessCaptureHandoff, ProcessCaptureRepair, StorageFaultKind,
};
use any_agent::tool::{
    ToolOutput,
    opaque::{ProcessAdmission, ProcessAdmissionError, ProcessBootstrap, Registration, ToolError},
};
use sha2::{Digest, Sha256};

use crate::command::{
    CommandBackend,
    process_manager::{
        CommandOutputSnapshot, CommandProcessFinalResult, CommandProcessManager,
        CommandStartRequest,
    },
};
use pl_tool_command::exec::ExecOutcome;

/// Retains complete captured bytes under a stable, readable resource identity.
pub trait CommandOutputArchive: fmt::Debug + Send + Sync + 'static {
    /// Archives output after physical process exit and stream drain.
    ///
    /// # Errors
    /// On failure, keep the source capture intact so the host can retry archiving without
    /// re-executing the command. Never return a temporary path as a durable resource.
    fn retain(
        &self,
        thread_id: &str,
        snapshot: &CommandOutputSnapshot,
        stream: crate::command::CommandCaptureStream,
    ) -> impl Future<Output = Result<ResourceReference, ToolError>> + Send;
}

// Keep the authoring trait ergonomic while storing heterogeneous archive implementations.
pub(crate) trait FrozenCommandOutputArchive: fmt::Debug + Send + Sync {
    fn retain_capture<'a>(
        &'a self,
        thread_id: &'a str,
        snapshot: &'a CommandOutputSnapshot,
        stream: crate::command::CommandCaptureStream,
    ) -> futures::future::BoxFuture<'a, Result<ResourceReference, ToolError>>;
}

impl<A: CommandOutputArchive> FrozenCommandOutputArchive for A {
    fn retain_capture<'a>(
        &'a self,
        thread_id: &'a str,
        snapshot: &'a CommandOutputSnapshot,
        stream: crate::command::CommandCaptureStream,
    ) -> futures::future::BoxFuture<'a, Result<ResourceReference, ToolError>> {
        Box::pin(self.retain(thread_id, snapshot, stream))
    }
}

/// Thread-owned exec registration over a frozen set of authorized execution routes.
#[derive(Debug)]
pub struct ThreadExecTool<B: CommandBackend = crate::command::ExecutorCommandBackend> {
    definition: pl_agent_tool::ToolDefinition,
    processes: Arc<CommandProcessManager<B>>,
    domains: Arc<crate::execution_domain::ThreadExecutionDomains<B>>,
    owns_processes: bool,
}

impl<B: CommandBackend> ThreadExecTool<B> {
    /// Owns a fresh process manager for a standalone tool installation.
    pub fn new(
        domains: Arc<crate::execution_domain::ThreadExecutionDomains<B>>,
        definition: pl_agent_tool::ToolDefinition,
    ) -> Self {
        Self {
            definition,
            processes: Arc::new(CommandProcessManager::unbound()),
            domains,
            owns_processes: true,
        }
    }

    /// Borrows the Thread's process manager across catalog refreshes.
    /// The activation owner closes the manager at the Thread's retirement boundary.
    pub fn from_process_manager(
        processes: Arc<CommandProcessManager<B>>,
        domains: Arc<crate::execution_domain::ThreadExecutionDomains<B>>,
        definition: pl_agent_tool::ToolDefinition,
    ) -> Self {
        Self {
            definition,
            processes,
            domains,
            owns_processes: false,
        }
    }

    /// Transfers this instance with the host's frozen model declaration.
    ///
    /// The supplied preparation has already validated the registration identity.
    pub fn registration(
        self,
        prepared: any_agent::tool::opaque::PreparedRegistration,
    ) -> Registration {
        let admission = self.process_admission();
        prepared
            .attach(pl_agent_tool::ToolHandle::new(
                crate::binding::NativeWorkspaceTool::new(self),
            ))
            .with_presentation_contract(any_agent::model::ToolPresentationContract::new(
                "builtin.exec@3",
            ))
            .with_process_spawn(admission)
    }

    /// Frozen author-side preflight. It reserves the manager's real Thread/endpoint slot
    /// before the Owner can publish a pid, without I/O, physical startup or approval.
    pub fn process_admission(&self) -> ProcessAdmission {
        let processes = self.processes.clone();
        let domains = self.domains.clone();
        ProcessAdmission::new(Self::validate_input, move |context, domain| {
            let target = Arc::new(domains.command(Some(domain)).map_err(|error| {
                let permission = matches!(
                    error,
                    crate::execution_domain::ExecutionDomainError::PermissionDenied(_)
                        | crate::execution_domain::ExecutionDomainError::NoCommands(_)
                );
                if permission {
                    ProcessAdmissionError::PermissionDenied(ToolError::new(error))
                } else {
                    ProcessAdmissionError::DomainUnavailable(ToolError::new(error))
                }
            })?);
            let prepared = processes
                .prepare_bound_task(target, context.thread_id, context.task_id)
                .map_err(|error| {
                    let failure = error.failure();
                    let error = ToolError::new(error);
                    match failure {
                        crate::command::CommandRunFailure::CapacityUnavailable => {
                            ProcessAdmissionError::CapacityUnavailable(error)
                        }
                        crate::command::CommandRunFailure::PermissionDenied => {
                            ProcessAdmissionError::PermissionDenied(error)
                        }
                        crate::command::CommandRunFailure::TargetUnavailable => {
                            ProcessAdmissionError::DomainUnavailable(error)
                        }
                        _ => ProcessAdmissionError::NotAvailable(error),
                    }
                })?;
            Ok(ProcessBootstrap::new(
                prepared.target.metadata.domain.clone(),
                prepared,
            ))
        })
    }

    /// Owner uses this pure validator before Process registration and side effects.
    pub fn validate_input(input: &OpaquePayload) -> Result<String, ToolError> {
        let input = super::parse_and_validate_exec_input(
            any_agent::binding::json_input_text(input).map_err(ToolError::new)?,
        )
        .map_err(super::ExecInputError::into_tool_error)?;
        Ok(input
            .as_input()
            .domain
            .clone()
            .unwrap_or_else(|| "workspace".into()))
    }
}

/// Retry retaining the same confirmed prefix in desktop history. Never reconstruct
/// unknown capture bytes, append to the target file or execute the command again.
#[derive(Debug)]
struct ArchiveRetentionObligation {
    archive: Arc<dyn FrozenCommandOutputArchive>,
    binding: String,
    thread_id: String,
    call_id: String,
    native_domain: Option<String>,
    handoff: Option<Arc<ProcessCaptureHandoff>>,
    snapshot: CommandOutputSnapshot,
    kind: StorageFaultKind,
    stream: crate::command::CommandCaptureStream,
}

impl ArchiveRetentionObligation {
    fn new(
        archive: Arc<dyn FrozenCommandOutputArchive>,
        binding: String,
        thread_id: &str,
        call_id: &str,
        snapshot: CommandOutputSnapshot,
        kind: StorageFaultKind,
        stream: crate::command::CommandCaptureStream,
    ) -> Self {
        Self {
            archive,
            binding,
            thread_id: thread_id.to_owned(),
            call_id: call_id.to_owned(),
            native_domain: None,
            handoff: None,
            snapshot,
            kind,
            stream,
        }
    }
}

impl ArchiveRetentionObligation {
    fn capture_path(&self) -> &std::path::Path {
        match self.stream {
            crate::command::CommandCaptureStream::Stdout => &self.snapshot.capture_file,
            crate::command::CommandCaptureStream::Stderr => &self.snapshot.stderr_capture_file,
        }
    }
}

impl OutputRetryObligation for ArchiveRetentionObligation {
    fn identity(&self) -> String {
        serde_json::json!([
            self.thread_id,
            self.call_id,
            self.binding,
            match self.stream {
                crate::command::CommandCaptureStream::Stdout => "stdout",
                crate::command::CommandCaptureStream::Stderr => "stderr",
            },
            self.capture_path().display().to_string(),
        ])
        .to_string()
    }
    fn retry(&self) -> OutputRetryFuture<'_> {
        Box::pin(async move {
            let reference = super::capture_retention::retain(
                &*self.archive,
                &self.thread_id,
                &self.snapshot,
                self.stream,
            )
            .await
            .map_err(|error| ColdStoreError {
                source: Box::new(error),
            })?;
            // The stored reference belongs to the already-committed tool result of this same call:
            // name that identity so the owner attaches the reference to it instead of leaving an
            // orphan blob the UI and cold recovery can never locate.
            Ok(OutputRetryOutcome::StoredWithRepair(OutputRepair {
                call_id: self.call_id.clone(),
                reference,
            }))
        })
    }

    fn process_capture_repair(&self, repair: &OutputRepair) -> Option<ProcessCaptureRepair> {
        let domain = self.native_domain.as_ref()?;
        if repair.call_id != self.call_id {
            return None;
        }
        let proof = ProcessCaptureRepair::new(
            self.call_id.clone(),
            self.snapshot.process_id.clone(),
            domain.clone(),
            super::capture_retention::process_capture_stream(self.stream),
            self.received_bytes(),
            repair.reference.clone(),
        );
        Some(match &self.handoff {
            Some(handoff) => proof.with_handoff(handoff.clone()),
            None => proof,
        })
    }

    fn received_bytes(&self) -> u64 {
        self.snapshot
            .confirmed_bytes(self.stream)
            .expect("archive obligations require a confirmed prefix")
    }

    fn location(&self) -> String {
        self.capture_path().display().to_string()
    }

    fn kind(&self) -> StorageFaultKind {
        self.kind
    }
}

/// exec 在进程语义之外的结构化失败原因。
///
/// 生产者把结构化事实报成 typed 错误而不是只拼一段文本，调用方因此能把"命令按自己声明的输出
/// 上限被终止"与"退出码失败、超时、取消"分开处理，而不必解析诊断文本。
#[derive(Debug, thiserror::Error)]
pub enum ExecFailure {
    /// The process and capture completed; its nonzero status is business output.
    #[error("command did not complete successfully: Command exited with code {exit_code}")]
    NonzeroExit { exit_code: i32 },
    #[error("command did not complete successfully: {0}")]
    Process(String),
    #[error("command output capture failed: {}", .0.message())]
    Capture(pl_tool_command::process::CommandCaptureFailure),
    /// 命令输出触及本 operation 的单命令落盘上限：命令已被终止，已写出的部分保留并照常归档。
    ///
    /// 这是预期内的容量终止，不是可靠保存故障：它不欠任何可靠保存义务，进程管理器也不会为它
    /// 挂 `OutputRetryObligation`，因此不会触发无限 repair。
    #[error(
        "command output exceeded the {limit_bytes}-byte per-command capture limit: confirmed stored bytes: {charged_bytes:?}, observed refused bytes: {refused_bytes:?}"
    )]
    OutputLimitExceeded {
        /// 本 operation 生效的落盘上限（字节）。
        limit_bytes: u64,
        /// 已接纳（因此已保留）的存储成本。
        charged_bytes: Option<u64>,
        /// 被拒绝接纳的存储成本。
        refused_bytes: Option<u64>,
    },
}

impl<B: CommandBackend> pl_agent_tool::Tool for ThreadExecTool<B> {
    type Input = any_agent::context::OpaquePayload;
    type Context = crate::invocation::WorkspaceInvocation;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: crate::invocation::WorkspaceInvocation,
    ) -> Result<ToolOutput, ToolError> {
        let validated = super::parse_and_validate_exec_input(
            any_agent::binding::json_input_text(&input).map_err(ToolError::new)?,
        )
        .map_err(super::ExecInputError::into_tool_error)?;
        let input = validated.as_input();
        let requested = input.domain.as_deref();
        let native = context
            .tasks
            .as_ref()
            .is_some_and(|tasks| tasks.requires_process_bootstrap());
        let prepared = context.tasks.as_ref()
            .and_then(|tasks| tasks.take_process_bootstrap())
            .map(|bootstrap| bootstrap.into_reservation::<crate::command::process_manager::PreparedCommandAdmission<B>>())
            .transpose().map_err(ToolError::new)?;
        if native && prepared.is_none() {
            return Err(ToolError::new(
                any_agent::thread::ThreadError::TaskNotAvailable,
            ));
        }
        let target = match &prepared {
            Some(prepared) => prepared.target.clone(),
            None => Arc::new(
                self.domains
                    .command(requested)
                    .map_err(|error| super::output::domain_error(error, &context, requested))?,
            ),
        };
        // The Native Owner supplies its Process TaskId. External adapters must supply
        // a stable same-owner call identity and use the same manager, not an OS pid.
        let task_id =
            super::output::current_receipt(&context).unwrap_or_else(|| context.call_id.clone());
        let capture_key = safe_identity(&task_id);
        let (observer, previews) = super::progress::ExecOutputObserver::channel();
        let (request, requested_body_bytes) =
            validated.into_process_request(context.cancellation.clone());
        let call = crate::command::process_manager::CommandInvocation::new(&context);
        let request = CommandStartRequest {
            command: request.command,
            interactive: request.interactive,
            cwd: request.cwd,
            timeout: request.timeout,
            max_output_bytes: request.max_output_bytes,
            session_id: context.owner_id.clone(),
            tool_id: capture_key.clone(),
            call_id: capture_key,
            cancellation_token: Some(request.cancellation),
            output_observer: Some(observer),
        };
        let execution = async {
            match prepared {
                Some(prepared) => {
                    self.processes
                        .run_prepared_task(
                            prepared,
                            &context.owner_id,
                            &task_id,
                            request,
                            Some(&call),
                        )
                        .await
                }
                None => {
                    self.processes
                        .run_bound_task(target.clone(), &task_id, request, Some(&call))
                        .await
                }
            }
        };
        let result = super::progress::drive(execution, previews, context.tasks.as_deref()).await;
        let metadata = call.execution();
        let result = pl_tool_command::exec::ExecResult {
            snapshot: result.map_err(|error| {
                super::output::start_error(error, &context, metadata.or(Some(&target.metadata)))
            })?,
            requested_body_bytes,
        };
        let archive = target
            .archive
            .as_ref()
            .expect("thread commands have an archive");
        let snapshot = &result.snapshot;
        let handoff = if native {
            self.processes
                .prepare_native_capture_handoff(snapshot, &target.metadata.domain)
                .await
                .map(|retirement| {
                    Arc::new(ProcessCaptureHandoff::new(move || {
                        retirement.acknowledge_native();
                    }))
                })
        } else {
            None
        };
        let mut resources = Vec::new();
        let mut archive_error = None;
        for stream in [
            crate::command::CommandCaptureStream::Stdout,
            crate::command::CommandCaptureStream::Stderr,
        ] {
            // A disconnected or abandoned stream has no trustworthy prefix to retain.
            if snapshot
                .confirmed_bytes(stream)
                .is_none_or(|bytes| bytes == 0)
            {
                continue;
            }
            match super::capture_retention::retain(&**archive, &context.owner_id, snapshot, stream)
                .await
            {
                Ok(reference) => resources.push((stream, reference)),
                Err(error) => {
                    let error = attach_archive_obligation(
                        error,
                        archive.clone(),
                        &target,
                        &context,
                        snapshot,
                        stream,
                        handoff.clone(),
                    );
                    if let Some(fault) = error.source.downcast_ref::<OutputStorageFault>() {
                        report_output_storage_fault(
                            context.tasks.as_deref(),
                            &Arc::new(fault.clone()),
                        )
                        .await;
                    }
                    if archive_error.is_none() {
                        archive_error = Some(error);
                    }
                }
            }
        }
        let snapshot = &result.snapshot;
        let receipt = super::output::current_receipt(&context);
        let mut authored = result
            .result_with_execution(
                &resources,
                receipt.as_deref(),
                metadata
                    .map(serde_json::to_value)
                    .transpose()
                    .map_err(ToolError::new)?
                    .as_ref(),
                target.output_root.as_deref(),
            )
            .map_err(ToolError::new)?;
        let capture_retained = [
            crate::command::CommandCaptureStream::Stdout,
            crate::command::CommandCaptureStream::Stderr,
        ]
        .into_iter()
        .all(|stream| {
            snapshot.confirmed_bytes(stream).is_some_and(|bytes| {
                bytes == 0 || resources.iter().any(|(retained, _)| *retained == stream)
            })
        });
        if capture_retained && let Some(mut details) = authored.details().cloned() {
            details["command"]["archiveStatus"] = "retained".into();
            authored = authored.with_details(details);
        }
        let mut output = ToolOutput::new(
            authored.map_content(|text| ContextContent::Text { text: text.into() }),
        )
        .with_committed_external_effect();
        if let Some(handoff) = handoff {
            let retained = [
                crate::command::CommandCaptureStream::Stdout,
                crate::command::CommandCaptureStream::Stderr,
            ]
            .into_iter()
            .filter(|stream| {
                snapshot.confirmed_bytes(*stream) == Some(0)
                    || resources.iter().any(|(retained, _)| retained == stream)
            })
            .map(super::capture_retention::process_capture_stream)
            .collect::<Vec<_>>();
            output =
                output.with_process_output_handoff(move || handoff.acknowledge_original(&retained));
        }
        if let Some(error) = archive_error {
            return Err(error.with_output(output));
        }
        match result.outcome() {
            ExecOutcome::TimedOut => {
                Err(ToolError::new(any_agent::thread::ThreadError::TaskTimedOut)
                    .with_output(output))
            }
            ExecOutcome::Interrupted => Err(ToolError::new(
                any_agent::thread::ThreadError::TaskInterrupted,
            )
            .with_output(output)),
            ExecOutcome::Cancelled => {
                Err(ToolError::new(any_agent::thread::ThreadError::Cancelled).with_output(output))
            }
            ExecOutcome::CaptureFailed => Err(ToolError::new(ExecFailure::Capture(
                snapshot
                    .output_failure
                    .clone()
                    .expect("capture failure has an observed cause"),
            ))
            .with_output(output)),
            ExecOutcome::OutputLimit(limit) => {
                Err(ToolError::new(ExecFailure::OutputLimitExceeded {
                    limit_bytes: limit.limit_bytes,
                    charged_bytes: limit.charged_bytes,
                    refused_bytes: limit.refused_bytes,
                })
                .with_output(output))
            }
            ExecOutcome::Succeeded => Ok(output),
            ExecOutcome::Failed => {
                let failure = match snapshot.state.final_result() {
                    Some(CommandProcessFinalResult::Failed {
                        failure:
                            pl_tool_command::process::CommandProcessFailure::Exited {
                                exit_code: Some(exit_code),
                            },
                    }) if *exit_code != 0
                        && snapshot.output_failure.is_none()
                        && snapshot.signal.is_none() =>
                    {
                        return Err(ToolError::operation(
                            ExecFailure::NonzeroExit {
                                exit_code: *exit_code,
                            },
                            output,
                        ));
                    }
                    _ => ExecFailure::Process(result.snapshot.message),
                };
                Err(ToolError::new(failure).with_output(output))
            }
        }
    }

    async fn close(&self) -> Result<(), ToolError> {
        if self.owns_processes {
            self.processes.close().await;
        }
        Ok(())
    }
}

/// Attaches the archive's retriable obligation to an archive failure that named it.
///
/// Only a failure that already arrived as a typed [`OutputStorageFault`] is rebuilt with the
/// obligation; any other archive error (invalid media, integrity, a plain policy refusal) is returned
/// unchanged, because it is not a reliable-output storage obligation the owner could retry.
fn attach_archive_obligation<B>(
    error: ToolError,
    archive: Arc<dyn FrozenCommandOutputArchive>,
    target: &crate::execution_domain::CommandTarget<B>,
    context: &crate::invocation::WorkspaceInvocation,
    snapshot: &CommandOutputSnapshot,
    stream: crate::command::CommandCaptureStream,
    handoff: Option<Arc<ProcessCaptureHandoff>>,
) -> ToolError {
    let Some(fault) = error.source.downcast_ref::<OutputStorageFault>() else {
        return error;
    };
    let kind = fault.kind;
    let source = fault.source.clone();
    let mut obligation = ArchiveRetentionObligation::new(
        archive,
        serde_json::json!([
            target.metadata.domain,
            target.stable_endpoint,
            target.executor.map(|id| id.to_string())
        ])
        .to_string(),
        &context.owner_id,
        &context.call_id,
        snapshot.clone(),
        kind,
        stream,
    );
    if context
        .tasks
        .as_ref()
        .is_some_and(|tasks| tasks.requires_process_bootstrap())
    {
        obligation.native_domain = Some(target.metadata.domain.clone());
        obligation.handoff = handoff;
    }
    ToolError::new(OutputStorageFault::new(kind, source).with_obligation(Arc::new(obligation)))
}

/// Reports one typed output fault through the running call's reliable channel, if it has one.
async fn report_output_storage_fault(
    tasks: Option<&dyn crate::invocation::CommandTaskAccess>,
    fault: &Arc<OutputStorageFault>,
) {
    if let Some(tasks) = tasks {
        // A closed owner or a revoked executor still blocks admission through the return path below,
        // so a refused notification is not the only report; but it must never be silently dropped, so
        // the exact reason is surfaced instead of being discarded.
        if let Err(error) = tasks.report_storage_fault(fault.clone()).await {
            tracing::warn!(%error, "the running call could not report its output storage fault early");
        }
    }
}

// Model-supplied call IDs are not filesystem components.
fn safe_identity(id: &str) -> String {
    let digest = Sha256::digest(id.as_bytes());
    format!("task-{}", hex::encode(digest))
}

#[cfg(all(test, target_os = "linux"))]
mod archive_tests {
    use super::*;
    use crate::command::{CommandCaptureStream, ExecutorCommandBackend};
    use std::time::Duration;

    #[derive(Debug)]
    struct Archive;
    impl CommandOutputArchive for Archive {
        async fn retain(
            &self,
            _thread_id: &str,
            _snapshot: &CommandOutputSnapshot,
            _stream: CommandCaptureStream,
        ) -> Result<ResourceReference, ToolError> {
            unreachable!("the test inspects obligation identities before retry")
        }
    }

    #[tokio::test]
    async fn archive_retries_distinguish_tasks_streams_and_bindings_at_the_same_path()
    -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let backend = Arc::new(ExecutorCommandBackend::local(root.path())?);
        let manager = CommandProcessManager::new(backend.clone());
        let snapshot = manager
            .run_task(
                "task-test",
                CommandStartRequest {
                    command: "printf test".into(),
                    interactive: false,
                    cwd: None,
                    timeout: Some(Duration::from_secs(5)),
                    max_output_bytes: 4096,
                    session_id: "archive".into(),
                    tool_id: "task-test".into(),
                    call_id: "task-test".into(),
                    cancellation_token: None,
                    output_observer: None,
                },
            )
            .await?;
        manager.close().await;
        backend.executor().close().await?;
        let mut snapshot = snapshot;
        snapshot.stderr_capture_file = snapshot.capture_file.clone();
        let operation = |task: &str, binding: &str, stream| {
            ArchiveRetentionObligation::new(
                Arc::new(Archive),
                binding.into(),
                "archive",
                task,
                snapshot.clone(),
                StorageFaultKind::BlobFailed,
                stream,
            )
        };
        let one = operation(
            "call-1",
            "workspace/endpoint-1",
            CommandCaptureStream::Stdout,
        );
        let cross_domain = operation("call-1", "host/endpoint-2", CommandCaptureStream::Stdout);
        let cross_task = operation(
            "call-2",
            "workspace/endpoint-1",
            CommandCaptureStream::Stdout,
        );
        let cross_stream = operation(
            "call-1",
            "workspace/endpoint-1",
            CommandCaptureStream::Stderr,
        );
        assert_eq!(one.location(), cross_domain.location());
        assert_eq!(one.location(), cross_stream.location());
        for other in [cross_domain, cross_task, cross_stream] {
            assert_ne!(one.identity(), other.identity());
        }
        assert_eq!(
            one.identity(),
            operation(
                "call-1",
                "workspace/endpoint-1",
                CommandCaptureStream::Stdout
            )
            .identity()
        );
        Ok(())
    }
}
