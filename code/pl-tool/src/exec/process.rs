//! Same-Thread authorization and physical I/O over the Owner's Process identity.
use crate::command::{
    CommandBackend, CommandProcessInfo, CommandProcessManager, ProcessCloseReceipt, ProcessError,
    ProcessErrorCode, ProcessInfo, ProcessReadOptions, ProcessReadPage, ProcessResult,
    ProcessStatus, ProcessWaitTimeout, ProcessWriteReceipt,
};
use crate::execution_domain::{ExecutionDomainError, ThreadExecutionDomains};
use any_agent::thread::{
    ProcessObservation, ProcessWait, TaskAccess, ToolDelivery,
    task::{TaskRecord, TaskStatus},
};
use any_agent::tool::{opaque::ToolAuthorization, task::TaskCancellationReceipt};
use pl_tool_command::list_commands::ListCommandsArgs;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// A capability for the calling Program, sharing the Thread's existing physical manager.
#[derive(Debug)]
pub struct ThreadProcessControl<B: CommandBackend = crate::command::ExecutorCommandBackend> {
    processes: Arc<CommandProcessManager<B>>,
    domains: Arc<ThreadExecutionDomains<B>>,
    tasks: TaskAccess,
    resources: Option<any_agent::context::ResourceAccess>,
}

/// A reliable terminal delivery offered to Lua. Confirm only after preparing a successful return.
#[derive(Debug)]
pub enum ThreadProcessWait {
    Terminal {
        result: Box<ProcessResult>,
        observation: Box<ProcessObservation>,
    },
    Timeout(ProcessWaitTimeout),
}

impl<B: CommandBackend> ThreadProcessControl<B> {
    pub fn new(
        processes: Arc<CommandProcessManager<B>>,
        domains: Arc<ThreadExecutionDomains<B>>,
        tasks: TaskAccess,
    ) -> Self {
        Self {
            processes,
            domains,
            tasks,
            resources: None,
        }
    }

    /// Reuses the Thread's verified resource service for archived captures, including cold results.
    pub fn with_resources(mut self, resources: any_agent::context::ResourceAccess) -> Self {
        self.resources = Some(resources);
        self
    }

    /// Lists only authorized Process tasks. Admission, OS facts and archived delivery may
    /// briefly disagree while startup or capture handoff is in progress.
    pub async fn ps(
        &self,
        args: &ListCommandsArgs,
    ) -> Result<Vec<CommandProcessInfo>, ProcessError> {
        let pid = args.pid.as_deref();
        let domain = args.domain.as_deref();
        if pid == Some("") {
            return Err(ProcessError::new(
                ProcessErrorCode::InvalidArgument,
                "pid must be nonempty",
            ));
        }
        let records = match pid {
            Some(pid) => vec![self.authorize_process(pid, domain).await?],
            None => {
                if let Some(domain) = domain {
                    self.authorize_domain(domain)?;
                }
                self.tasks
                    .list_processes(domain)
                    .await
                    .map_err(owner_error)?
            }
        };
        let mut results = Vec::with_capacity(records.len());
        for record in records {
            match self.command_info(record).await {
                Ok(info) if !args.active_only || info.process.status.is_active() => {
                    results.push(info);
                }
                Ok(_) => {}
                Err(error)
                    if pid.is_none()
                        && matches!(
                            error.code,
                            ProcessErrorCode::PermissionDenied | ProcessErrorCode::NotFound
                        ) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(results)
    }

    async fn command_info(
        &self,
        mut record: TaskRecord,
    ) -> Result<CommandProcessInfo, ProcessError> {
        self.authorize_record(&record).await?;
        let domain = record.process_domain.as_deref();
        let invocation = self
            .processes
            .process_invocation(&record.id, domain)
            .await?;
        let physical = if record.status.is_terminal() {
            None // A committed terminal result is authoritative.
        } else {
            match self.processes.process_result(&record.id, domain, 0).await {
                Ok(result) => Some(result.info),
                Err(error) if error.code == ProcessErrorCode::NotFound => {
                    // Startup may still be pending, or terminal handoff may have won the race.
                    record = self.authorize_process(&record.id, domain).await?;
                    None
                }
                Err(error) => return Err(error),
            }
        };
        let (mut process, archived_cwd) = if record.status.is_terminal() {
            match self.terminal_delivery(&record).await {
                Ok(delivery) => {
                    let cwd = delivery
                        .output
                        .details()
                        .and_then(|details| details.get("execution"))
                        .filter(|execution| {
                            execution["domain"].as_str() == record.process_domain.as_deref()
                        })
                        .and_then(|execution| execution["cwd"].as_str())
                        .map(str::to_owned);
                    (saved_process_result(&record, &delivery)?.info, cwd)
                }
                Err(error) if error.code == ProcessErrorCode::NotAvailable => {
                    (process_without_delivery(&record).info, None)
                }
                Err(error) => return Err(error),
            }
        } else {
            (physical.unwrap_or_else(|| starting_info(&record)), None)
        };
        process.cancel_requested |= record.cancel_requested;
        let (command, interactive, cwd) = match invocation {
            Some(invocation) => (
                Some(invocation.command.clone()),
                Some(invocation.interactive),
                invocation.resolved_cwd.clone().or(archived_cwd),
            ),
            None => {
                let input = record
                    .invocation
                    .as_ref()
                    .filter(|call| {
                        call.tool_id == record.tool_id
                            && call.call_id == record.call_id
                            && call.rejection.is_none()
                    })
                    .and_then(|call| {
                        any_agent::binding::decode_tool_input::<super::ExecInput>(&call.arguments)
                            .ok()
                    });
                let (command, interactive) = input.map_or((None, None), |input| {
                    (Some(input.command), Some(input.interactive))
                });
                (command, interactive, archived_cwd)
            }
        };
        // Awaiting the physical or archived facts must not broaden the original grant.
        self.authorize_process(&record.id, record.process_domain.as_deref())
            .await?;
        Ok(CommandProcessInfo {
            process,
            command,
            interactive,
            cwd,
            started_at_ms: record.started_at_ms,
            finished_at_ms: record.finished_at_ms,
            origin_program_id: record.origin_program_id,
        })
    }

    pub async fn read(
        &self,
        pid: &str,
        fd: u8,
        options: ProcessReadOptions,
    ) -> Result<ProcessReadPage, ProcessError> {
        let record = self
            .authorize_process(pid, options.domain.as_deref())
            .await?;
        if record.status.is_terminal()
            && let Some(resources) = &self.resources
        {
            return self.archived_page(&record, fd, options, resources).await;
        }
        let page = self
            .processes
            .read_if_registered(pid, fd, options.clone())
            .await?;
        let record = self
            .authorize_process(pid, options.domain.as_deref())
            .await?;
        if let Some(page) = page {
            return Ok(page);
        }
        if record.status.is_terminal() {
            return match &self.resources {
                Some(resources) => self.archived_page(&record, fd, options, resources).await,
                None => Err(CommandProcessManager::<B>::missing_process()),
            };
        }
        // The Owner has accepted the PID, but the backend had no registered capture at lookup.
        crate::command::process_manager::capture_page(
            pid,
            fd,
            options,
            crate::command::CommandCapturePage {
                bytes: Vec::new(),
                available_bytes: 0,
            },
            false,
            false,
        )
    }

    async fn archived_page(
        &self,
        record: &TaskRecord,
        fd: u8,
        options: ProcessReadOptions,
        resources: &any_agent::context::ResourceAccess,
    ) -> Result<ProcessReadPage, ProcessError> {
        let delivery = self.terminal_delivery(record).await?;
        let page = read_retained(&self.tasks, record, &delivery, fd, options, resources).await?;
        self.authorize_process(&record.id, record.process_domain.as_deref())
            .await?;
        Ok(page)
    }

    pub async fn write(
        &self,
        pid: &str,
        fd: u8,
        data: &[u8],
        domain: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<ProcessWriteReceipt, ProcessError> {
        self.wait_for_pipe(pid, domain, &cancellation).await?;
        self.processes
            .write(pid, fd, data, domain, cancellation)
            .await
    }

    pub async fn close(
        &self,
        pid: &str,
        fd: u8,
        domain: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<ProcessCloseReceipt, ProcessError> {
        self.wait_for_pipe(pid, domain, &cancellation).await?;
        self.processes
            .close_stdin(pid, fd, domain, cancellation)
            .await
    }

    async fn wait_for_pipe(
        &self,
        pid: &str,
        domain: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<(), ProcessError> {
        let record = self.authorize_process(pid, domain).await?;
        if record.status.is_terminal() {
            return Ok(()); // The manager can still confirm a previously closed stdin.
        }
        tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                return Err(ProcessError::new(ProcessErrorCode::Cancelled, "process operation cancelled"));
            }
            stopped = self.tasks.observe_task_stop(pid) => {
                stopped.map_err(owner_error)?;
                return Err(ProcessError::new(ProcessErrorCode::NotAvailable, "process stopped before stdin was ready"));
            }
            result = self.processes.wait_for_registration(pid) => result?,
        }
        self.authorize_process(pid, domain).await?;
        Ok(())
    }

    pub async fn kill(
        &self,
        pid: &str,
        domain: Option<&str>,
    ) -> Result<TaskCancellationReceipt, ProcessError> {
        self.authorize_process(pid, domain).await?;
        self.tasks
            .cancel_process(pid, domain)
            .await
            .map_err(owner_error)
    }

    /// Waits for Owner commit, including reliable capture archive, rather than physical exit alone.
    pub async fn wait(
        &self,
        pid: &str,
        domain: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<ThreadProcessWait, ProcessError> {
        self.wait_with_lifetime(pid, domain, timeout, CancellationToken::new())
            .await
    }

    pub(crate) async fn wait_with_lifetime(
        &self,
        pid: &str,
        domain: Option<&str>,
        timeout: Option<Duration>,
        lifetime: CancellationToken,
    ) -> Result<ThreadProcessWait, ProcessError> {
        if timeout.is_some_and(|timeout| timeout.is_zero()) {
            return Err(ProcessError::new(
                ProcessErrorCode::InvalidArgument,
                "wait timeout must be positive",
            ));
        }
        let deadline = timeout
            .map(|timeout| {
                tokio::time::Instant::now()
                    .checked_add(timeout)
                    .ok_or_else(|| {
                        ProcessError::new(
                            ProcessErrorCode::InvalidArgument,
                            "wait timeout overflows platform clock",
                        )
                    })
            })
            .transpose()?;
        self.authorize_process(pid, domain).await?;
        match self
            .tasks
            .wait_terminal_with_lifetime(pid, domain, deadline, lifetime)
            .await
            .map_err(owner_error)?
        {
            ProcessWait::Terminal(mut observation) => {
                for grant in self
                    .authorize_record(observation.task())
                    .await?
                    .into_iter()
                    .flatten()
                {
                    observation.bind_domain_authorization(grant);
                }
                let result = saved_process_result(observation.task(), observation.delivery())?;
                Ok(ThreadProcessWait::Terminal {
                    result: Box::new(result),
                    observation,
                })
            }
            ProcessWait::TimedOut(record) => {
                let info = self.command_info(*record).await?.process;
                Ok(ThreadProcessWait::Timeout(ProcessWaitTimeout {
                    pid: info.pid,
                    domain: info.domain,
                    status: if info.status == ProcessStatus::Starting {
                        ProcessStatus::Starting
                    } else {
                        ProcessStatus::Running
                    },
                    timed_out: true,
                }))
            }
        }
    }

    async fn authorize_process(
        &self,
        pid: &str,
        domain: Option<&str>,
    ) -> Result<TaskRecord, ProcessError> {
        let record = self.tasks.process(pid, domain).await.map_err(owner_error)?;
        self.authorize_record(&record).await?;
        Ok(record)
    }

    async fn authorize_record(
        &self,
        record: &TaskRecord,
    ) -> Result<[Option<ToolAuthorization>; 2], ProcessError> {
        let domain = record.process_domain.as_deref().ok_or_else(|| {
            ProcessError::new(
                ProcessErrorCode::NotAvailable,
                "process domain is unavailable",
            )
        })?;
        let route = self.authorize_domain(domain)?;
        let original = self.processes.authorize_bound_process(&record.id, domain)?;
        Ok([original, route])
    }

    fn authorize_domain(&self, domain: &str) -> Result<Option<ToolAuthorization>, ProcessError> {
        self.domains.authorize_process(domain).map_err(|error| {
            let code = match error {
                ExecutionDomainError::InvalidId(_) => ProcessErrorCode::InvalidArgument,
                ExecutionDomainError::Unknown(_) => ProcessErrorCode::NotFound,
                ExecutionDomainError::NoCommands(_) | ExecutionDomainError::PermissionDenied(_) => {
                    ProcessErrorCode::PermissionDenied
                }
                _ => ProcessErrorCode::DomainUnavailable,
            };
            ProcessError::new(code, error.to_string())
        })
    }

    async fn terminal_delivery(&self, record: &TaskRecord) -> Result<ToolDelivery, ProcessError> {
        let fact = self
            .tasks
            .durable(&record.id)
            .await
            .map_err(owner_error)?
            .ok_or_else(|| {
                ProcessError::new(
                    ProcessErrorCode::NotAvailable,
                    "terminal process fact is unavailable",
                )
            })?;
        let delivery = fact.delivery.ok_or_else(|| {
            ProcessError::new(
                ProcessErrorCode::NotAvailable,
                "terminal process delivery is unavailable",
            )
        })?;
        Ok(delivery)
    }
}

async fn read_retained(
    tasks: &TaskAccess,
    task: &TaskRecord,
    delivery: &ToolDelivery,
    fd: u8,
    options: ProcessReadOptions,
    resources: &any_agent::context::ResourceAccess,
) -> Result<ProcessReadPage, ProcessError> {
    use tokio::io::AsyncReadExt;
    let result = saved_process_result(task, delivery)?;
    let (stream, expected_id, descriptor, resource_key) = match fd {
        1 => (
            crate::command::CommandCaptureStream::Stdout,
            result.stdout_ref.as_deref(),
            "stdout",
            "stdoutResource",
        ),
        2 => (
            crate::command::CommandCaptureStream::Stderr,
            result.stderr_ref.as_deref(),
            "stderr",
            "stderrResource",
        ),
        _ => {
            return Err(ProcessError::new(
                ProcessErrorCode::InvalidArgument,
                "read requires fd 1 or 2",
            ));
        }
    };
    let command = delivery
        .output
        .details()
        .and_then(|details| details.get("command"));
    // Preview truncation is independent of the retained original. Only capture failure
    // makes a retained byte stream partial.
    let capture_partial = command
        .and_then(|details| details["captureStatus"].as_str())
        .is_some_and(|status| status != "complete");
    let limit = options.limit.unwrap_or(16_384);
    if !(1..=65_536).contains(&limit) {
        return Err(ProcessError::new(
            ProcessErrorCode::InvalidArgument,
            "limit must be in 1..65536",
        ));
    }
    let reference = if expected_id.is_some() {
        crate::command::process_manager::retained_capture_reference(
            delivery.output.details(),
            stream,
            expected_id,
        )?
    } else {
        let proof = tasks
            .repaired_process_capture(
                &task.id,
                task.process_domain.as_deref(),
                super::capture_retention::process_capture_stream(stream),
            )
            .await
            .map_err(owner_error)?;
        let Some(proof) = proof else {
            if command.is_some_and(|details| {
                let capture = &details["capture"][descriptor];
                details[resource_key].is_null()
                    && capture["state"].as_str() == Some("complete")
                    && capture["confirmedBytes"].as_u64() == Some(0)
            }) {
                return crate::command::process_manager::capture_page(
                    &task.id,
                    fd,
                    options,
                    crate::command::CommandCapturePage {
                        bytes: Vec::new(),
                        available_bytes: 0,
                    },
                    true,
                    false,
                );
            }
            return Err(ProcessError::new(
                ProcessErrorCode::NotAvailable,
                "process has no retained raw capture for this fd",
            ));
        };
        proof.validate_original(task, delivery).map_err(|error| {
            ProcessError::new(ProcessErrorCode::NotAvailable, error.to_string())
        })?;
        proof.reference
    };
    let cursor = options.cursor.unwrap_or(0);
    if cursor > 9_007_199_254_740_991 || cursor > reference.byte_len() {
        return Err(ProcessError::new(
            ProcessErrorCode::StaleCursor,
            "cursor exceeds retained capture",
        ));
    }
    let available_bytes = reference.byte_len();
    let source = resources
        .open_stream(&reference, CancellationToken::new())
        .await
        .map_err(|error| ProcessError::new(ProcessErrorCode::NotAvailable, error.to_string()))?;
    let mut reader = source.into_reader();
    let skipped = tokio::io::copy(&mut (&mut reader).take(cursor), &mut tokio::io::sink())
        .await
        .map_err(|error| ProcessError::new(ProcessErrorCode::NotAvailable, error.to_string()))?;
    if skipped != cursor {
        return Err(ProcessError::new(
            ProcessErrorCode::NotAvailable,
            "verified capture prefix is missing",
        ));
    }
    let count = (available_bytes - cursor).min((limit + 3) as u64);
    let mut bytes = Vec::new();
    reader
        .take(count)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| ProcessError::new(ProcessErrorCode::NotAvailable, error.to_string()))?;
    if bytes.len() as u64 != count {
        return Err(ProcessError::new(
            ProcessErrorCode::NotAvailable,
            "verified capture page is incomplete",
        ));
    }
    crate::command::process_manager::capture_page(
        &task.id,
        fd,
        options,
        crate::command::CommandCapturePage {
            bytes,
            available_bytes,
        },
        true,
        capture_partial,
    )
}

fn starting_info(task: &TaskRecord) -> ProcessInfo {
    ProcessInfo {
        pid: task.id.clone(),
        domain: task
            .process_domain
            .clone()
            .unwrap_or_else(|| "workspace".into()),
        status: ProcessStatus::Starting,
        elapsed_ms: task.elapsed_ms(),
        cancel_requested: task.cancel_requested,
        code: None,
        signal: None,
    }
}

/// Reads only a Process Task's authored result. Never interprets arbitrary tool JSON as a process.
pub fn saved_process_result(
    task: &TaskRecord,
    delivery: &ToolDelivery,
) -> Result<ProcessResult, ProcessError> {
    use any_agent::thread::task::TaskKind;
    if task.kind != TaskKind::Process
        || task.call_id != delivery.call_id
        || task.tool_id != delivery.tool_id
    {
        return Err(ProcessError::new(
            ProcessErrorCode::NotAvailable,
            "process delivery identity is inconsistent",
        ));
    }
    if let Some(data) = delivery.output.data()
        && data.get("pid").is_some()
    {
        let mut result: ProcessResult = serde_json::from_value(data.clone()).map_err(|error| {
            ProcessError::new(ProcessErrorCode::NotAvailable, error.to_string())
        })?;
        if result.info.pid != task.id || Some(&result.info.domain) != task.process_domain.as_ref() {
            return Err(ProcessError::new(
                ProcessErrorCode::DomainMismatch,
                "saved process domain or pid is inconsistent",
            ));
        }
        result.info.cancel_requested |= task.cancel_requested;
        return Ok(result);
    }
    Ok(process_without_delivery(task))
}

// Cancellation, denial, cold interruption or failure before author startup may have no capture.
fn process_without_delivery(task: &TaskRecord) -> ProcessResult {
    let (status, code) = match task.status {
        TaskStatus::Interrupted => (ProcessStatus::Interrupted, ProcessErrorCode::Interrupted),
        TaskStatus::TimedOut => (ProcessStatus::TimedOut, ProcessErrorCode::TimedOut),
        TaskStatus::Cancelled => (ProcessStatus::Failed, ProcessErrorCode::Cancelled),
        _ => (ProcessStatus::Failed, ProcessErrorCode::ExecutionFailed),
    };
    let mut info = starting_info(task);
    info.status = status;
    ProcessResult {
        info,
        stdout: String::new(),
        stderr: String::new(),
        stdout_truncated: false,
        stderr_truncated: false,
        stdout_ref: None,
        stderr_ref: None,
        error: Some(ProcessError::new(
            code,
            format!("process ended with task status {:?}", task.status),
        )),
    }
}

fn owner_error(error: any_agent::thread::ThreadError) -> ProcessError {
    use any_agent::thread::ThreadError as Error;
    let code = match &error {
        Error::ProcessDomainMismatch => ProcessErrorCode::DomainMismatch,
        Error::TaskNotFound { .. } => ProcessErrorCode::NotFound,
        Error::TaskNotAvailable => ProcessErrorCode::NotAvailable,
        Error::Cancelled => ProcessErrorCode::Cancelled,
        Error::TaskTimedOut => ProcessErrorCode::TimedOut,
        Error::TaskInterrupted | Error::Closed => ProcessErrorCode::Interrupted,
        Error::TaskAccessDenied | Error::ToolPermissionRevoked | Error::TaskAccessExpired => {
            ProcessErrorCode::PermissionDenied
        }
        _ => ProcessErrorCode::ExecutionFailed,
    };
    ProcessError::new(code, error.to_string())
}
