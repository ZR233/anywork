use crate::command::{
    CommandBackend, CommandCaptureStream, CommandOutputSizes, CommandOutputTarget,
    CommandSpawnRequest, CommandStartControl, ManagedCommand,
};
use pl_protocol::{PureError, Result};
use pl_remote_helper::{Executor, TargetPath};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
#[derive(Debug, Clone)]
pub struct WorkspaceExecutionBinding {
    executor: Arc<Executor>,
    root: TargetPath,
}

impl WorkspaceExecutionBinding {
    pub fn new(
        executor: Executor,
        root: &str,
    ) -> std::result::Result<Self, pl_remote_helper::ExecutionError> {
        Ok(Self {
            root: executor.path(root)?,
            executor: Arc::new(executor),
        })
    }
    pub(crate) fn from_target(executor: Executor, root: TargetPath) -> Self {
        Self {
            executor: Arc::new(executor),
            root,
        }
    }
    pub fn executor(&self) -> &Executor {
        &self.executor
    }
    /// The original workspace lease can be observed without keeping its connection alive.
    pub(crate) fn executor_lease(&self) -> &Arc<Executor> {
        &self.executor
    }
    pub fn root(&self) -> &str {
        self.root.as_str()
    }
    pub fn is_same_binding(&self, other: &Self) -> bool {
        self.executor.id() == other.executor.id() && self.root == other.root
    }
    pub fn files(&self) -> crate::workspace_file::ExecutorWorkspaceFileBackend {
        crate::workspace_file::ExecutorWorkspaceFileBackend::from_binding(
            self.executor().clone(),
            self.root.clone(),
        )
    }
    pub fn commands(
        &self,
        environment: crate::environment::ExecutionEnvironment,
    ) -> ExecutorCommandBackend {
        ExecutorCommandBackend::from_target(self.executor().clone(), self.root.clone(), environment)
    }
    pub fn git(&self) -> crate::execution::ExecutorExecutionBackend {
        crate::execution::ExecutorExecutionBackend::new(self.executor().clone())
    }
    pub fn resolve_protocol_cwd(&self, cwd: Option<&Path>) -> Result<String> {
        let path = cwd
            .map(|cwd| cwd.to_str().ok_or_else(|| exec_error("cwd is not UTF-8")))
            .transpose()?
            .unwrap_or(".");
        if self.executor.target_info().os != "windows" && windows_cwd(path) {
            return Err(exec_error(
                "cwd uses a Windows drive or UNC path on a POSIX execution target",
            ));
        }
        self.executor
            .join_path(&self.root, path)
            .map(|path| path.as_str().into())
            .map_err(exec_error)
    }
    pub(crate) async fn validate_cwd(&self, cwd: &str) -> Result<String> {
        let path = self.executor.path(cwd).map_err(exec_error)?;
        let path = self
            .executor
            .fs()
            .canonicalize(&path)
            .await
            .map_err(exec_error)?;
        if !self
            .executor
            .fs()
            .metadata(&path)
            .await
            .map_err(exec_error)?
            .is_some_and(|metadata| metadata.is_dir)
        {
            return Err(exec_error("working directory is not a directory"));
        }
        Ok(path.as_str().into())
    }
    pub(crate) async fn validate_workspace_cwd(&self, cwd: &str) -> Result<String> {
        let cwd = self.validate_cwd(cwd).await?;
        let path = self.executor.path(&cwd).map_err(exec_error)?;
        if self
            .executor
            .relative_path(&self.root, &path)
            .map_err(exec_error)?
            .is_none()
        {
            return Err(exec_error(
                "working directory resolves outside the workspace",
            ));
        }
        Ok(cwd)
    }
}

#[derive(Debug, Clone)]
pub struct ExecutorCommandBackend {
    executor: Executor,
    root: TargetPath,
    environment: crate::environment::ExecutionEnvironment,
    child_environment: BTreeMap<String, String>,
    session_files: Option<crate::workspace::SessionFiles>,
}
impl ExecutorCommandBackend {
    pub fn new(
        executor: Executor,
        root: &str,
        environment: crate::environment::ExecutionEnvironment,
    ) -> std::result::Result<Self, pl_remote_helper::ExecutionError> {
        let root = executor.path(root)?;
        Ok(Self::from_target(executor, root, environment))
    }

    fn from_target(
        executor: Executor,
        root: TargetPath,
        mut environment: crate::environment::ExecutionEnvironment,
    ) -> Self {
        environment.arch = Some(executor.target_info().arch.clone());
        Self {
            root,
            executor,
            environment,
            child_environment: BTreeMap::new(),
            session_files: None,
        }
    }

    pub fn local(root: impl Into<std::path::PathBuf>) -> Result<Self> {
        let executor = Executor::local().map_err(exec_error)?;
        let root = root.into();
        Self::new(
            executor,
            root.to_str()
                .ok_or_else(|| exec_error("workspace path is not UTF-8"))?,
            crate::environment::ExecutionEnvironment::detect_local(),
        )
        .map_err(exec_error)
    }
    pub fn with_session_files(mut self, files: crate::workspace::SessionFiles) -> Self {
        self.session_files = Some(files);
        self
    }

    pub fn environment(&self) -> &crate::environment::ExecutionEnvironment {
        &self.environment
    }

    pub fn with_child_environment(mut self, environment: BTreeMap<String, String>) -> Self {
        self.child_environment = environment;
        self
    }
    pub fn with_execution_environment(
        mut self,
        mut environment: crate::environment::ExecutionEnvironment,
    ) -> Self {
        environment.arch = Some(self.executor.target_info().arch.clone());
        self.environment = environment;
        self
    }
    pub fn binding(&self) -> WorkspaceExecutionBinding {
        WorkspaceExecutionBinding::from_target(self.executor.clone(), self.root.clone())
    }
    pub fn executor(&self) -> &Executor {
        &self.executor
    }
    pub fn canonical_workspace_path(&self) -> &str {
        self.root.as_str()
    }
    pub fn is_same_binding(&self, other: &Self) -> bool {
        self.executor.id() == other.executor.id() && self.root == other.root
    }
    fn workspace_files(&self) -> crate::workspace_file::ExecutorWorkspaceFileBackend {
        crate::workspace_file::ExecutorWorkspaceFileBackend::new(
            self.executor.clone(),
            self.root.as_str(),
        )
        .expect("existing target path")
    }
    async fn spawn_controlled(
        &self,
        command: &mut pl_remote_helper::Command,
        start: CommandStartControl,
    ) -> Result<pl_remote_helper::Child> {
        start.check().map_err(exec_error)?;
        start.mark_start_attempted();
        tokio::select! {
            biased;
            _ = start.stopped() => Err(exec_error(start.check().expect_err("stopped control"))),
            child = command.spawn() => child.map_err(|error| {
                if matches!(error.knowledge, pl_remote_helper::StartKnowledge::NotStarted) {
                    start.confirm_not_started();
                }
                exec_error(error)
            }),
        }
    }
}

pub(crate) fn managed_child(
    mut child: pl_remote_helper::Child,
    _limit: Option<u64>,
) -> ManagedCommand {
    use crate::command::{CommandExit, CommandIo, CommandReader, CommandWriter};
    let pid = child.id();
    let io = CommandIo {
        stdin: child
            .stdin
            .take()
            .map(|pipe| Box::pin(pipe) as CommandWriter),
        stdout: child
            .stdout
            .take()
            .map(|pipe| Box::pin(pipe) as CommandReader),
        stderr: child
            .stderr
            .take()
            .map(|pipe| Box::pin(pipe) as CommandReader),
    };
    let (capture_owner, capture) = tokio::sync::oneshot::channel();
    ManagedCommand::new(pid, io, move |cancel| async move {
        let status = tokio::select! {
            biased;
            result=child.wait()=>result,
            _=cancel.cancelled()=>{
                child.start_kill().await.map_err(crate::command::CommandWaitError::from)?;
                child.wait().await
            }
        }
        .map_err(crate::command::CommandWaitError::from)?;
        // Root exit is published before waiting for reader/capture completion.
        let _ = capture_owner.send(child);
        Ok(CommandExit {
            exit_code: status.code(),
            signal: match status {
                pl_remote_helper::ProcessExit::Signal(signal) => Some(signal),
                _ => None,
            },
        })
    })
    .with_capture_completion(async move {
        let mut child = capture.await.map_err(|_| {
            crate::command::CommandWaitError::Backend(
                "capture owner ended before root observation".into(),
            )
        })?;
        child
            .finish_capture()
            .await
            .map_err(crate::command::CommandWaitError::from)
    })
}
fn exec_error(error: impl std::fmt::Display) -> PureError {
    crate::tool_error("exec", error)
}
impl CommandBackend for ExecutorCommandBackend {
    type Error = PureError;

    async fn resolve_cwd(&self, cwd: Option<&Path>) -> Result<String> {
        let binding = self.binding();
        binding
            .validate_cwd(&binding.resolve_protocol_cwd(cwd)?)
            .await
    }

    async fn output_target(
        &self,
        session_id: &str,
        tool_id: &str,
        _call_id: &str,
        _command: &str,
    ) -> Result<CommandOutputTarget> {
        let files = self
            .session_files
            .clone()
            .unwrap_or_else(|| crate::workspace::SessionFiles::new(session_id));
        let model_file = files.command_output(tool_id);
        let target = self
            .executor
            .join_path(
                &self.root,
                model_file
                    .to_str()
                    .ok_or_else(|| exec_error("output path is not UTF-8"))?,
            )
            .map_err(exec_error)?;
        let stderr_model = files.command_stderr_output(tool_id);
        let stderr = self
            .executor
            .join_path(
                &self.root,
                stderr_model
                    .to_str()
                    .ok_or_else(|| exec_error("capture path is not UTF-8"))?,
            )
            .map_err(exec_error)?;
        Ok(CommandOutputTarget::new(
            target.as_str(),
            model_file,
            stderr.as_str(),
            stderr_model,
        ))
    }

    async fn spawn(&self, request: CommandSpawnRequest) -> Result<ManagedCommand> {
        let argv = crate::command::shell::argv_for_environment(&self.environment, &request.command);
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| exec_error("shell argv is empty"))?;
        let mut command = self.executor.command(program);
        command
            .args(args)
            .current_dir(&request.cwd)
            .envs(self.child_environment.clone())
            .env_remove("BASH_ENV")
            .env_remove("ENV")
            .stdin(if request.interactive {
                pl_remote_helper::Stdio::Piped
            } else {
                pl_remote_helper::Stdio::Null
            })
            .stdout(pl_remote_helper::Stdio::Piped)
            .stderr(pl_remote_helper::Stdio::Piped)
            .capture(pl_remote_helper::CaptureSpec {
                stdout_path: request
                    .output_target
                    .capture_file()
                    .to_str()
                    .ok_or_else(|| exec_error("capture path is not UTF-8"))?
                    .into(),
                stderr_path: request
                    .output_target
                    .stream_capture_file(CommandCaptureStream::Stderr)
                    .to_str()
                    .ok_or_else(|| exec_error("capture path is not UTF-8"))?
                    .into(),
                max_bytes: request.capture_limit_bytes,
            });
        let child = self
            .spawn_controlled(&mut command, request.start_control)
            .await?;
        Ok(managed_child(child, Some(request.capture_limit_bytes)))
    }

    async fn prepare_output(
        &self,
        target: &CommandOutputTarget,
        _command: &str,
        _working_directory: &str,
        _capture_limit_bytes: u64,
    ) -> Result<()> {
        crate::workspace::prepare_command_capture(
            &self.workspace_files(),
            target.model_file(),
            self.session_files.as_ref(),
        )
        .await?;
        // The remote helper owns the capture beside the remote workspace and streams it to the live
        // observer; there is no local fragment, so the local committed length starts at zero.
        Ok(())
    }

    async fn publish_output(&self, _target: &CommandOutputTarget) -> Result<()> {
        Ok(())
    }

    async fn collect_output_artifacts(
        &self,
        _target: &CommandOutputTarget,
        _sizes: CommandOutputSizes,
    ) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }

    async fn read_capture(
        &self,
        target: &CommandOutputTarget,
        stream: CommandCaptureStream,
        cursor: u64,
        limit: usize,
    ) -> std::result::Result<
        crate::command::CommandCapturePage,
        pl_tool_command::process::ProcessError,
    > {
        use pl_tool_command::process::{ProcessError, ProcessErrorCode};
        use tokio::io::AsyncReadExt;
        let failure = |error: pl_remote_helper::ExecutionError| {
            ProcessError::new(
                if self.executor.is_closed() {
                    ProcessErrorCode::DomainUnavailable
                } else {
                    ProcessErrorCode::NotAvailable
                },
                error.to_string(),
            )
        };
        let path = target.stream_capture_file(stream).to_str().ok_or_else(|| {
            ProcessError::new(ProcessErrorCode::NotAvailable, "capture path is not UTF-8")
        })?;
        let path = self.executor.path(path).map_err(failure)?;
        let files = self.executor.fs();
        let size = files
            .metadata(&path)
            .await
            .map_err(failure)?
            .filter(|metadata| metadata.is_file)
            .ok_or_else(|| {
                ProcessError::new(
                    ProcessErrorCode::NotAvailable,
                    "raw capture file is missing",
                )
            })?
            .len;
        if cursor > size {
            return Err(ProcessError::new(
                ProcessErrorCode::StaleCursor,
                "cursor exceeds captured bytes",
            ));
        }
        let mut reader = files.read(&path).await.map_err(failure)?;
        // FileSystem owns the OS reads and cancellation. Its current cross-domain protocol
        // streams files; do not reopen captures through host-local paths or another executor.
        let skipped = tokio::io::copy(&mut (&mut reader).take(cursor), &mut tokio::io::sink())
            .await
            .map_err(|error| {
                ProcessError::new(ProcessErrorCode::NotAvailable, error.to_string())
            })?;
        if skipped != cursor {
            return Err(ProcessError::new(
                ProcessErrorCode::StaleCursor,
                "capture prefix is missing",
            ));
        }
        let mut bytes = Vec::new();
        let count = (size - cursor).min(limit as u64);
        reader
            .take(count)
            .read_to_end(&mut bytes)
            .await
            .map_err(|error| {
                ProcessError::new(ProcessErrorCode::NotAvailable, error.to_string())
            })?;
        if bytes.len() as u64 != count {
            return Err(ProcessError::new(
                ProcessErrorCode::NotAvailable,
                "raw capture changed or ended before the observed extent",
            ));
        }
        Ok(crate::command::CommandCapturePage {
            bytes,
            available_bytes: size,
        })
    }
}

fn windows_cwd(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
        || path.starts_with(r"\\")
}
