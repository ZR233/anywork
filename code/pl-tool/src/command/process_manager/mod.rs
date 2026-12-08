use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use pl_protocol::PureError;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, Notify};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::backend::{
    CommandBackend, CommandOutputSizes, CommandOutputTarget, CommandSpawnRequest, CommandWriter,
};
use super::head_tail_buffer::HeadTailBuffer;
use crate::{execution_domain::CommandTarget, invocation::WorkspaceInvocation, tool_error};
use any_agent::{model::ToolExecutionMetadata, tool::opaque::ToolAuthorization};

mod lifecycle;
mod snapshot;
mod start_error;
pub(crate) use start_error::CommandAdmissionError;
pub use start_error::{CommandRunError, CommandRunFailure};
mod proc;
mod state;
mod stream_io;
use lifecycle::{CommandLifecycle, spawn_lifecycle_task};
pub use pl_tool_command::process::{
    CommandProcessInfo, ProcessCloseReceipt, ProcessEncoding, ProcessError, ProcessErrorCode,
    ProcessInfo, ProcessReadOptions, ProcessReadPage, ProcessResult, ProcessStatus,
    ProcessWaitResult, ProcessWaitTimeout, ProcessWriteReceipt,
};
pub use proc::CommandTerminalHandoff;
pub(crate) use proc::{capture_page, retained_capture_reference};
use snapshot::message_for_state;
use state::CommandProcessTransition;
pub use state::{
    CommandCaptureFailure, CommandProcessFailure, CommandProcessFinalResult,
    CommandProcessLifecycle, CommandTerminationReason, DrainingCommandProcess, FinalCommandProcess,
    RunningCommandProcess, TerminatingCommandProcess,
};
use stream_io::{read_stderr, read_stdout};

const INTERNAL_BUFFER_BYTES: usize = 64 * 1024;
/// Execution-side raw stdout/stderr share this per-command budget.
pub const MAX_CAPTURE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProcessManagerLifecycle {
    #[default]
    Open,
    Closing,
    Closed,
}

#[derive(Debug)]
pub struct CommandProcessManager<B>
where
    B: CommandBackend,
{
    state: Arc<std::sync::Mutex<CommandProcessManagerState<B>>>,
    backend: Option<Arc<B>>,
    limits: Arc<CommandProcessLimits>,
    lifetime: Arc<ManagerLifetime>,
    tasks: TaskTracker,
    registered: Arc<Notify>,
}

impl<B> Clone for CommandProcessManager<B>
where
    B: CommandBackend,
{
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
            backend: self.backend.clone(),
            limits: self.limits.clone(),
            lifetime: self.lifetime.clone(),
            tasks: self.tasks.clone(),
            registered: self.registered.clone(),
        }
    }
}

/// Optional limits on simultaneous admissions. Per-endpoint keys are stable endpoint identities.
/// An absent limit leaves the existing underlying Executor transport limits in effect.
#[derive(Debug, Clone, Default)]
pub struct CommandProcessLimits {
    pub total: Option<usize>,
    pub per_endpoint: BTreeMap<String, usize>,
}

#[derive(Debug)]
struct CommandProcessManagerState<B> {
    lifecycle: ProcessManagerLifecycle,
    entries: HashMap<String, Arc<CommandProcessEntry<B>>>,
    occupied: HashMap<String, ReservedProcess>,
    retired_access: HashMap<String, RetiredProcessAccess>,
}

/// The original permission and pipe policy must outlive the physical Native entry.
#[derive(Debug, Clone)]
struct RetiredProcessAccess {
    domain: String,
    authorization: Option<ToolAuthorization>,
    executor: Option<Weak<pl_remote_helper::Executor>>,
    invocation: Arc<CommandInvocationFacts>,
    stdin_closed: bool,
}

/// Facts frozen when the physical manager starts a command, independent of its capture.
#[derive(Clone)]
pub struct CommandInvocationFacts {
    pub command: String,
    pub requested_cwd: Option<PathBuf>,
    pub resolved_cwd: Option<String>,
    pub interactive: bool,
}

impl std::fmt::Debug for CommandInvocationFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandInvocationFacts")
            .field("interactive", &self.interactive)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct ReservedProcess {
    endpoint: String,
    authorization: Option<ToolAuthorization>,
}

struct StartReservation<B> {
    state: Weak<std::sync::Mutex<CommandProcessManagerState<B>>>,
    id: String,
}

/// One physical admission, prepared synchronously before the Native Owner publishes its pid.
/// No process, file or timer exists yet. Dropping this value rolls back the exact manager slot.
pub(crate) struct PreparedCommandAdmission<B> {
    pub(crate) target: Arc<CommandTarget<B>>,
    thread_id: String,
    reservation: StartReservation<B>,
}

impl<B> Drop for StartReservation<B> {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .occupied
                .remove(&self.id);
        }
    }
}

pub(crate) struct CommandInvocation<'a> {
    context: &'a WorkspaceInvocation,
    execution: OnceLock<ToolExecutionMetadata>,
}

impl<'a> CommandInvocation<'a> {
    pub(crate) fn new(context: &'a WorkspaceInvocation) -> Self {
        Self {
            context,
            execution: OnceLock::new(),
        }
    }

    async fn report(&self, execution: ToolExecutionMetadata) -> Result<(), PureError> {
        self.execution
            .set(execution.clone())
            .expect("one frozen target per invocation");
        self.context
            .report_execution_metadata(execution)
            .await
            .map_err(|error| tool_error("exec", error))
    }

    pub(crate) fn execution(&self) -> Option<&ToolExecutionMetadata> {
        self.execution.get()
    }
}

pub(crate) struct CommandProcessEntry<B> {
    process_id: String,
    started_at: tokio::time::Instant,
    finished_at: OnceLock<tokio::time::Instant>,
    cancellation: CancellationToken,
    invocation: Arc<CommandInvocationFacts>,
    target: Arc<CommandTarget<B>>,
    execution: ToolExecutionMetadata,
    capacity: std::sync::Mutex<Option<StartReservation<B>>>,
    output_target: CommandOutputTarget,
    stdin: Mutex<CommandInput>,
    input_stopped: CancellationToken,
    state: Mutex<CommandProcessState>,
    notify: Notify,
    output_observer: Option<Arc<dyn CommandOutputObserver>>,
    /// Ends abandoned preview reads; each Drop settles its capture observation.
    drain_stopped: CancellationToken,
    /// Asks the lifecycle to terminate the process after a hard output failure.
    ///
    /// The read tasks hold a clone, so a capture that can no longer continue stops the process tree
    /// immediately instead of leaving it running while its output is silently dropped.
    output_failure: CancellationToken,
}

impl<B> std::fmt::Debug for CommandProcessEntry<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandProcessEntry")
            .field("process_id", &self.process_id)
            .field("execution", &self.execution)
            .field("output_file", &self.output_target.model_file())
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct CommandProcessState {
    lifecycle: CommandProcessLifecycle,
    stdout_open: bool,
    stderr_open: bool,
    stdout: HeadTailBuffer,
    stderr: HeadTailBuffer,
    output_revision: u64,
    exit: Option<crate::command::CommandExit>,
    /// 本 operation 的落盘上限（字节），启动时由 backend 声明或取 PL 默认值。
    capture_limit_bytes: u64,
    capture_result: Option<crate::command::CommandCaptureResult>,
    capture_completion_observed: bool,
    /// 本 operation 生效的模型可见输出字节上限；`None` 表示沿用既有截断语义。
    model_output_bytes_cap: Option<u64>,
    /// Exact reason a hard output capture failure terminated this operation, if any.
    output_failure: Option<CommandCaptureFailure>,
}

struct CommandInput {
    writer: Option<CommandWriter>,
    close_state: crate::command::StdinCloseState,
}

pub struct CommandStartRequest {
    pub command: String,
    pub interactive: bool,
    pub cwd: Option<PathBuf>,
    pub timeout: Option<Duration>,
    pub max_output_bytes: usize,
    pub session_id: String,
    pub tool_id: String,
    pub call_id: String,
    pub cancellation_token: Option<CancellationToken>,
    pub output_observer: Option<Arc<dyn CommandOutputObserver>>,
}

impl std::fmt::Debug for CommandStartRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandStartRequest")
            .field("interactive", &self.interactive)
            .field("cwd", &self.cwd)
            .field("timeout", &self.timeout)
            .field("max_output_bytes", &self.max_output_bytes)
            .field("session_id", &self.session_id)
            .field("tool_id", &self.tool_id)
            .field("call_id", &self.call_id)
            .field("cancellation_token", &self.cancellation_token.is_some())
            .finish_non_exhaustive()
    }
}

pub use pl_tool_command::process::{CommandOutputLimit, CommandOutputSnapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutputStream {
    Stdout,
    Stderr,
}

/// 命令输出实时观察者。
///
/// `CommandProcessManager` 在读取 stdout/stderr chunk 后调用实现者，
/// 用于把后台进程输出投影到上层 timeline 或其他 live 观察通道。
pub trait CommandOutputObserver: Send + Sync + 'static {
    fn output_chunk(&self, stream: CommandOutputStream, chunk: &[u8], revision: u64);
    fn output_closed(&self, _stream: CommandOutputStream) {}
    /// Reports a hard capture failure the moment the reader observes it.
    ///
    /// The reader calls this under the failing operation's own boundary, *before* the process tree
    /// finishes terminating and draining, so an observer that holds the running call's channel can
    /// latch the typed fault while the call is still in flight instead of only when `execute`
    /// unwinds. The default is a no-op so a preview-only observer need not care.
    fn output_failed(&self, _failure: &CommandCaptureFailure) {}
}

#[derive(Debug, Default)]
struct ManagerLifetime(CancellationToken);

impl Drop for ManagerLifetime {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl<B: CommandBackend> any_agent::thread::ThreadResource for CommandProcessManager<B> {
    fn begin_shutdown(&self) {
        CommandProcessManager::begin_shutdown(self);
    }

    fn stop_and_join(&self) -> futures::future::BoxFuture<'_, ()> {
        Box::pin(CommandProcessManager::stop_and_join(self))
    }

    fn release(&self) -> futures::future::BoxFuture<'_, ()> {
        Box::pin(async { self.release() })
    }
}

impl<B> CommandProcessManager<B>
where
    B: CommandBackend,
{
    /// Single-backend process owner for direct callers of `start` or `run_task`.
    pub fn new(backend: Arc<B>) -> Self {
        Self {
            backend: Some(backend),
            ..Self::unbound()
        }
    }

    /// Thread activation owner. Each command supplies its own frozen target at admission.
    pub fn unbound() -> Self {
        Self::with_limits(CommandProcessLimits::default())
    }

    pub fn with_limits(limits: CommandProcessLimits) -> Self {
        Self {
            state: Arc::new(std::sync::Mutex::new(CommandProcessManagerState {
                lifecycle: ProcessManagerLifecycle::Open,
                entries: HashMap::new(),
                occupied: HashMap::new(),
                retired_access: HashMap::new(),
            })),
            backend: None,
            limits: Arc::new(limits),
            lifetime: Arc::new(ManagerLifetime::default()),
            tasks: TaskTracker::new(),
            registered: Arc::new(Notify::new()),
        }
    }

    pub fn lifecycle(&self) -> ProcessManagerLifecycle {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .lifecycle
    }

    /// Ends admission and requests cancellation without waiting for process I/O.
    pub fn begin_shutdown(&self) {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.lifecycle == ProcessManagerLifecycle::Closed {
                return;
            }
            state.lifecycle = ProcessManagerLifecycle::Closing;
        }
        self.lifetime.0.cancel();
        self.tasks.close();
    }

    /// Joins the physical process trees and I/O while preserving their entries.
    /// The result owner can still retry retention before releasing the manager.
    pub async fn stop_and_join(&self) {
        self.begin_shutdown();
        self.tasks.wait().await;
    }

    /// Joins the physical work and clears the manager at final owner retirement.
    /// Safe to invoke concurrently or repeatedly.
    pub async fn close(&self) {
        self.stop_and_join().await;
        self.release();
    }

    fn release(&self) {
        let entries = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.occupied.clear();
            state.retired_access.clear();
            state.lifecycle = ProcessManagerLifecycle::Closed;
            std::mem::take(&mut state.entries)
        };
        // An entry can still own its reservation if a backend worker panicked.
        // Releasing that last owner may reenter the manager's state lock.
        drop(entries);
    }

    fn standalone(&self) -> Result<Arc<CommandTarget<B>>, PureError> {
        self.backend
            .as_ref()
            .map(|backend| Arc::new(CommandTarget::standalone(backend.clone())))
            .ok_or_else(|| {
                tool_error(
                    "exec",
                    "this command process manager requires a bound execution domain",
                )
            })
    }

    /// Runs a command under its session task ID until process exit and output drain.
    ///
    /// # Errors
    /// Returns spawn, capture, identity, or output publication failures. Cancellation
    /// is passed to the process lifecycle and does not abandon the process waiter.
    pub async fn run_task(
        &self,
        task_id: &str,
        request: CommandStartRequest,
    ) -> Result<CommandOutputSnapshot, CommandRunError> {
        let target = self.standalone().map_err(|source| CommandRunError {
            failure: CommandRunFailure::StartFailed,
            process_started: Some(false),
            source,
        })?;
        self.run_bound_task(target, task_id, request, None).await
    }

    pub(crate) async fn run_bound_task(
        &self,
        target: Arc<CommandTarget<B>>,
        task_id: &str,
        request: CommandStartRequest,
        invocation: Option<&CommandInvocation<'_>>,
    ) -> Result<CommandOutputSnapshot, CommandRunError> {
        let thread_id = request.session_id.clone();
        let prepared = self
            .prepare_bound_task(target, &thread_id, task_id)
            .map_err(|source| CommandRunError {
                failure: source.failure(),
                process_started: Some(false),
                source: source.into(),
            })?;
        self.run_prepared_task(prepared, &thread_id, task_id, request, invocation)
            .await
    }

    /// Uses the same real capacity ledger as ACP starts, without creating any business I/O.
    pub(crate) fn prepare_bound_task(
        &self,
        target: Arc<CommandTarget<B>>,
        thread_id: &str,
        task_id: &str,
    ) -> Result<PreparedCommandAdmission<B>, CommandAdmissionError> {
        target.check_available()?;
        let reservation = self.reserve_start(
            task_id,
            &target.stable_endpoint,
            target.authorization().cloned(),
        )?;
        Ok(PreparedCommandAdmission {
            target,
            thread_id: thread_id.to_owned(),
            reservation,
        })
    }

    /// Consumes the Owner's exact reservation after the existing authorization/approval gates.
    /// It never resolves the domain or reserves physical capacity a second time.
    pub(crate) async fn run_prepared_task(
        &self,
        prepared: PreparedCommandAdmission<B>,
        thread_id: &str,
        task_id: &str,
        request: CommandStartRequest,
        invocation: Option<&CommandInvocation<'_>>,
    ) -> Result<CommandOutputSnapshot, CommandRunError> {
        if prepared.thread_id != thread_id
            || prepared.reservation.id != task_id
            || !prepared
                .reservation
                .state
                .ptr_eq(&Arc::downgrade(&self.state))
        {
            return Err(CommandRunError {
                failure: CommandRunFailure::PermissionDenied,
                process_started: Some(false),
                source: tool_error(
                    "exec",
                    "prepared process admission belongs to another invocation or manager",
                ),
            });
        }
        let max_output_bytes = request.max_output_bytes;
        let control = self
            .start_control(&request)
            .map_err(|source| CommandRunError {
                failure: CommandRunFailure::ArgumentOutOfRange,
                process_started: Some(false),
                source,
            })?;
        let entry = self
            .start_entry(prepared, request, control.clone(), invocation)
            .await
            .map_err(|source| {
                let stopped = control.check();
                let failure = if matches!(source, CommandAdmissionError::Process(_)) {
                    match stopped {
                        Err(super::backend::CommandStartError::Cancelled) => {
                            CommandRunFailure::Cancelled
                        }
                        Err(super::backend::CommandStartError::Expired) => {
                            CommandRunFailure::TimedOut
                        }
                        _ if control.start_attempted() => CommandRunFailure::StartUncertain,
                        _ => CommandRunFailure::StartFailed,
                    }
                } else {
                    source.failure()
                };
                CommandRunError {
                    failure,
                    process_started: (!control.start_attempted()).then_some(false),
                    source: source.into(),
                }
            })?;
        loop {
            let notified = entry.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if entry.is_final().await {
                break;
            }
            notified.await;
        }
        self.snapshot_entry(&entry, max_output_bytes)
            .await
            .map_err(|source| CommandRunError {
                failure: CommandRunFailure::OutputPublication,
                process_started: Some(true),
                source,
            })
    }

    fn start_control(
        &self,
        request: &CommandStartRequest,
    ) -> Result<super::backend::CommandStartControl, PureError> {
        let deadline = request
            .timeout
            .map(|timeout| {
                tokio::time::Instant::now()
                    .checked_add(timeout)
                    .ok_or_else(|| {
                        tool_error("exec", "timeoutMs cannot be represented by this platform")
                    })
            })
            .transpose()?;
        Ok(super::backend::CommandStartControl::new(
            deadline,
            request.cancellation_token.clone().unwrap_or_default(),
            self.lifetime.0.clone(),
        ))
    }

    async fn start_entry(
        &self,
        prepared: PreparedCommandAdmission<B>,
        request: CommandStartRequest,
        start_control: super::backend::CommandStartControl,
        invocation: Option<&CommandInvocation<'_>>,
    ) -> Result<Arc<CommandProcessEntry<B>>, CommandAdmissionError> {
        let PreparedCommandAdmission {
            target,
            reservation,
            ..
        } = prepared;
        // Holding a reservation while approval or History is pending cannot spawn a child.
        // Track physical startup only once the author crosses the same gate shutdown seals.
        let _startup = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.lifecycle != ProcessManagerLifecycle::Open {
                return Err(tool_error("exec", "Task cancelled before admission").into());
            }
            self.tasks.token()
        };
        if request
            .cancellation_token
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
            || self.lifetime.0.is_cancelled()
        {
            return Err(tool_error("exec", "Task cancelled before admission").into());
        }
        target.check_available()?;
        // The transferred reservation and tracker token protect this same startup until entry
        // registration or rejected-child cleanup. Approval time is excluded from the clock below.
        let started_at = tokio::time::Instant::now();
        let backend = &target.backend;
        let preparation = async {
            let working_directory = backend
                .resolve_cwd(request.cwd.as_deref())
                .await
                .map_err(|error| tool_error("exec", error))?;
            let mut execution = target.metadata.clone();
            execution.resolved_cwd = Some(working_directory.clone());
            if let Some(invocation) = invocation {
                invocation.report(execution.clone()).await?;
            }
            let output_target = backend
                .output_target(
                    &request.session_id,
                    &request.tool_id,
                    &request.call_id,
                    &request.command,
                )
                .await
                .map_err(|error| tool_error("exec", error))?;
            let capture_limit_bytes = backend.capture_limit_bytes().unwrap_or(MAX_CAPTURE_BYTES);
            start_control
                .check()
                .map_err(|error| tool_error("exec", error))?;
            target.check_available()?;
            backend
                .prepare_output(
                    &output_target,
                    &request.command,
                    &working_directory,
                    capture_limit_bytes,
                )
                .await
                .map_err(|error| tool_error("exec", error))?;
            Ok::<_, CommandAdmissionError>((
                working_directory,
                output_target,
                capture_limit_bytes,
                backend.model_output_bytes_cap(),
                execution,
            ))
        };
        let prepared = tokio::select! {
            biased;
            _ = start_control.stopped() => {
                return Err(tool_error("exec", start_control.check().expect_err("stopped control")).into());
            }
            result = preparation => result,
        };
        let process_id = reservation.id.clone();

        start_control
            .check()
            .map_err(|error| tool_error("exec", error))?;
        target.check_available()?;
        let (
            working_directory,
            output_target,
            capture_limit_bytes,
            model_output_bytes_cap,
            execution,
        ) = prepared?;
        let invocation = Arc::new(CommandInvocationFacts {
            command: request.command.clone(),
            requested_cwd: request.cwd,
            resolved_cwd: execution.resolved_cwd.clone(),
            interactive: request.interactive,
        });
        let child = backend
            .spawn(CommandSpawnRequest {
                start_control: start_control.clone(),
                process_id: process_id.clone(),
                command: request.command,
                interactive: request.interactive,
                cwd: working_directory,
                output_target: output_target.clone(),
                capture_limit_bytes,
            })
            .await;
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                if !start_control.start_attempted() {
                    target.check_available()?;
                }
                return Err(tool_error("exec", error).into());
            }
        };
        let stdout = child.take_stdout();
        let stderr = child.take_stderr();
        let stdout_open = stdout.is_some();
        let stderr_open = stderr.is_some();
        let stdin = child.take_stdin();
        let close_state = if stdin.is_some() {
            crate::command::StdinCloseState::Open
        } else {
            crate::command::StdinCloseState::Closed
        };
        let output_failure = CancellationToken::new();
        let cancellation = request.cancellation_token.clone().unwrap_or_default();
        let entry = Arc::new(CommandProcessEntry {
            process_id: process_id.clone(),
            started_at,
            finished_at: OnceLock::new(),
            cancellation: cancellation.clone(),
            invocation,
            execution,
            target,
            capacity: std::sync::Mutex::new(Some(reservation)),
            output_target,
            stdin: Mutex::new(CommandInput {
                writer: stdin,
                close_state,
            }),
            input_stopped: CancellationToken::new(),
            state: Mutex::new(CommandProcessState::new(
                stdout_open,
                stderr_open,
                capture_limit_bytes,
                model_output_bytes_cap,
            )),
            notify: Notify::new(),
            drain_stopped: CancellationToken::new(),
            output_observer: request.output_observer,
            output_failure: output_failure.clone(),
        });
        let admitted = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.lifecycle == ProcessManagerLifecycle::Open {
                state.entries.insert(process_id.clone(), entry.clone());
                spawn_lifecycle_task(
                    &self.tasks,
                    entry.clone(),
                    child,
                    CommandLifecycle {
                        deadline: start_control.deadline(),
                        task_cancellation: Some(cancellation),
                        manager_cancellation: self.lifetime.0.clone(),
                        output_failure,
                    },
                );

                if let Some(stdout) = stdout {
                    self.tasks.spawn(read_stdout(entry.clone(), stdout));
                }
                if let Some(stderr) = stderr {
                    self.tasks.spawn(read_stderr(entry.clone(), stderr));
                }
                Ok(())
            } else {
                Err((child, stdout, stderr))
            }
        };
        if let Err((mut child, stdout, stderr)) = admitted {
            drop(entry);
            drop(stdout);
            drop(stderr);
            child.cancellation().cancel();
            if child.wait().await.is_ok() {
                let _ = child.finish_capture().await;
            }
            return Err(
                tool_error("exec", "Command process manager closed before admission").into(),
            );
        }
        self.registered.notify_waiters();
        Ok(entry)
    }

    fn reserve_start(
        &self,
        task_id: &str,
        endpoint: &str,
        authorization: Option<ToolAuthorization>,
    ) -> Result<StartReservation<B>, CommandAdmissionError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.lifecycle != ProcessManagerLifecycle::Open {
            return Err(tool_error("exec", "Command process manager is closed").into());
        }
        if task_id.is_empty() || task_id.len() > 4096 {
            return Err(tool_error("exec", "invalid session task ID").into());
        }
        if state.entries.contains_key(task_id)
            || state.occupied.contains_key(task_id)
            || state.retired_access.contains_key(task_id)
        {
            return Err(tool_error("exec", "session task already owns a process").into());
        }
        let id = task_id.to_owned();
        if self
            .limits
            .total
            .is_some_and(|limit| state.occupied.len() >= limit)
            || self.limits.per_endpoint.get(endpoint).is_some_and(|limit| {
                state
                    .occupied
                    .values()
                    .filter(|occupied| occupied.endpoint == endpoint)
                    .count()
                    >= *limit
            })
        {
            return Err(CommandAdmissionError::Capacity);
        }
        state.occupied.insert(
            id.clone(),
            ReservedProcess {
                endpoint: endpoint.to_owned(),
                authorization,
            },
        );
        Ok(StartReservation {
            state: Arc::downgrade(&self.state),
            id,
        })
    }

    async fn entry(&self, process_id: &str) -> Option<Arc<CommandProcessEntry<B>>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(process_id)
            .cloned()
    }

    /// Observes the manager's registration handoff. Callers verify task ownership and race this
    /// observation against the original task's termination and the caller's cancellation.
    pub async fn wait_for_registration(&self, pid: &str) -> Result<(), ProcessError> {
        loop {
            let notified = self.registered.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.entry(pid).await.is_some() {
                return Ok(());
            }
            tokio::select! {
                () = self.lifetime.0.cancelled() => {
                    return Err(ProcessError::new(
                        ProcessErrorCode::NotAvailable,
                        "command process manager is closed",
                    ));
                }
                () = notified => {}
            }
        }
    }

    /// Reads current root and output observations without consuming the operation.
    pub async fn snapshot(
        &self,
        process_id: &str,
        max_output_chars: usize,
    ) -> Option<CommandOutputSnapshot> {
        let entry = self.entry(process_id).await?;
        self.snapshot_entry(&entry, max_output_chars).await.ok()
    }

    async fn snapshot_entry(
        &self,
        entry: &CommandProcessEntry<B>,
        max_output_chars: usize,
    ) -> Result<CommandOutputSnapshot, PureError> {
        let backend = &entry.target.backend;
        let (mut snapshot, sizes) = entry.snapshot(max_output_chars).await;
        let final_result = snapshot.state.is_final();
        let publication = async {
            backend.publish_output(&entry.output_target).await?;
            if final_result {
                snapshot.output_artifacts = backend
                    .collect_output_artifacts(&entry.output_target, sizes)
                    .await?;
            }
            Ok::<_, B::Error>(())
        }
        .await;
        publication.map_err(|error| tool_error("exec", error))?;
        Ok(snapshot)
    }
}

impl<B> CommandProcessEntry<B> {
    fn release_capacity(&self) {
        self.finished_at.get_or_init(tokio::time::Instant::now);
        self.capacity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    async fn can_accept_input(&self) -> bool {
        let state = self.state.lock().await;
        state.can_accept_input()
    }

    async fn is_final(&self) -> bool {
        self.state.lock().await.is_final()
    }

    async fn snapshot(
        &self,
        max_output_chars: usize,
    ) -> (CommandOutputSnapshot, CommandOutputSizes) {
        let state = self.state.lock().await;
        let process_id = self.process_id.clone();
        let message = message_for_state(&state);
        let sizes = CommandOutputSizes {
            stdout_bytes: state.stdout.total_bytes() as u64,
            stderr_bytes: state.stderr.total_bytes() as u64,
        };
        let (stdout_excerpt, stderr_excerpt) = (state.stdout.excerpt(), state.stderr.excerpt());
        let mut stdout_budget = max_output_chars.min(stdout_excerpt.display_len());
        let mut stderr_budget = max_output_chars.min(stderr_excerpt.display_len());
        let model_output_bytes_cap = state.model_output_bytes_cap();
        {
            let cap_bytes = model_output_bytes_cap
                .map(|cap| usize::try_from(cap).unwrap_or(usize::MAX))
                .unwrap_or(max_output_chars)
                .min(max_output_chars);
            let total = stdout_budget.saturating_add(stderr_budget);
            if total > cap_bytes {
                // 乘法在 u128 中进行，不能因饱和乘法把大预算错误分配给某一流。
                stdout_budget =
                    ((cap_bytes as u128 * stdout_budget as u128) / total as u128) as usize;
                stderr_budget = cap_bytes - stdout_budget;
            }
        }
        let capture_limit_bytes = state.capture_limit_bytes;
        let capture = state.capture_result.clone();
        let stdout_text_lossy = state.stdout.text_lossy();
        let stderr_text_lossy = state.stderr.text_lossy();
        let state_exit_code = state.exit.as_ref().and_then(|exit| exit.exit_code);
        let state_signal = state.exit.as_ref().and_then(|exit| exit.signal);
        let lifecycle = state.lifecycle.clone();
        let output_revision = state.output_revision;
        let output_failure = state.output_failure.clone();
        drop(state);
        let (stdout, stdout_omission_marker) = stdout_excerpt.project_with_omission(stdout_budget);
        let (stderr, stderr_omission_marker) = stderr_excerpt.project_with_omission(stderr_budget);
        (
            CommandOutputSnapshot {
                state: lifecycle,
                process_id,
                stdout,
                stderr,
                stdout_omission_marker,
                stderr_omission_marker,
                output_file: self.output_target.model_file().to_path_buf(),
                capture_file: self.output_target.capture_file().to_path_buf(),
                stderr_capture_file: self
                    .output_target
                    .stream_capture_file(super::backend::CommandCaptureStream::Stderr)
                    .to_path_buf(),
                stderr_output_file: self
                    .output_target
                    .stream_model_file(super::backend::CommandCaptureStream::Stderr)
                    .to_path_buf(),
                message,
                output_revision,
                exit_code: state_exit_code,
                signal: state_signal,
                elapsed_ms: self
                    .finished_at
                    .get()
                    .copied()
                    .unwrap_or_else(tokio::time::Instant::now)
                    .saturating_duration_since(self.started_at)
                    .as_millis()
                    .min(u64::MAX as u128) as u64,
                cancel_requested: self.cancellation.is_cancelled(),
                stdout_text_lossy,
                stderr_text_lossy,
                output_artifacts: Vec::new(),
                output_failure,
                capture,
                capture_limit_bytes,
                model_output_bytes_cap,
            },
            sizes,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamKind {
    Stdout,
    Stderr,
}

#[cfg(test)]
mod admission_tests {
    use super::*;
    use crate::command::ExecutorCommandBackend;

    #[tokio::test]
    async fn owner_pids_share_endpoint_and_thread_capacity() {
        let manager =
            CommandProcessManager::<ExecutorCommandBackend>::with_limits(CommandProcessLimits {
                total: Some(2),
                per_endpoint: BTreeMap::from([("endpoint-a".into(), 1)]),
            });
        let proc = manager
            .reserve_start("pid:original", "endpoint-a", None)
            .unwrap();
        assert_eq!(proc.id, "pid:original");
        assert!(matches!(
            manager.reserve_start("pid:a", "endpoint-a", None),
            Err(CommandAdmissionError::Capacity)
        ));
        let task = manager.reserve_start("pid:b", "endpoint-b", None).unwrap();
        assert!(matches!(
            manager.reserve_start("pid:c", "endpoint-c", None),
            Err(CommandAdmissionError::Capacity)
        ));
        drop(proc);
        let task_a = manager.reserve_start("pid:a", "endpoint-a", None).unwrap();
        assert!(matches!(
            manager.reserve_start("pid:other", "endpoint-a", None),
            Err(CommandAdmissionError::Capacity)
        ));
        manager.close().await;
        assert!(manager.reserve_start("pid:c", "endpoint-c", None).is_err());
        drop(task_a);
        drop(task);
        assert_eq!(manager.lifecycle(), ProcessManagerLifecycle::Closed);
    }

    #[test]
    fn reserved_pid_keeps_original_domain_authority_before_registration() {
        let manager = CommandProcessManager::<ExecutorCommandBackend>::unbound();
        let original = ToolAuthorization::unique();
        let _reservation = manager
            .reserve_start("pid:starting", "endpoint-a", Some(original.clone()))
            .unwrap();
        let grant = manager
            .authorize_bound_process("pid:starting", "workspace")
            .unwrap()
            .expect("original reservation grant");
        assert!(grant.same_instance(&original));
        original.revoke();
        assert!(!grant.is_active());
        assert_eq!(
            manager
                .authorize_bound_process("pid:starting", "workspace")
                .unwrap_err()
                .code,
            ProcessErrorCode::PermissionDenied,
        );
    }
}

#[cfg(test)]
mod tests;
