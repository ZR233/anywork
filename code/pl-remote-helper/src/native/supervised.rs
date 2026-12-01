use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::Ordering};
use std::time::Duration;

use crate::client::{ManagedWorker, ProcessCommand, ProcessTermination, WorkerClientError};
use crate::start_control::CommandStartControl;

use super::{
    CancellationToken, Command, ExecutionError, KillRequest, Launched, PipeOwners, ProcessExit,
    ProcessOwner, SpawnError, StartKnowledge, Stdio, mpsc, watch,
};

pub(super) async fn spawn(
    executable: &Path,
    command: &Command,
    program: OsString,
    directory: PathBuf,
    cancelled: &CancellationToken,
) -> Result<Launched, SpawnError> {
    let mut target = ProcessCommand::new(program)
        .args(command.arguments.iter().cloned())
        .current_dir(directory);
    if command.clear_environment {
        for key in command.executor.inner.environment.keys() {
            target = target.env_remove(key.clone());
        }
    }
    for (key, value) in &command.environment {
        target = match value {
            Some(value) => target.env(key, value),
            None => target.env_remove(key),
        };
    }
    let start = CommandStartControl::new(
        tokio::time::Instant::now() + Duration::from_secs(10),
        cancelled.clone(),
        command.executor.inner.closing.clone(),
    );
    let streams =
        [command.stdin, command.stdout, command.stderr].map(|io| io.unwrap_or(Stdio::Null));
    let mut worker = ManagedWorker::spawn_with_stdio(executable, target, &start, streams)
        .await
        .map_err(|error| {
            let knowledge = if start.start_attempted() {
                command
                    .executor
                    .inner
                    .process_cleanup_failed
                    .store(true, Ordering::Release);
                StartKnowledge::Unknown
            } else {
                StartKnowledge::NotStarted
            };
            SpawnError {
                knowledge,
                cause: worker_error(error),
            }
        })?;
    let started = tokio::select! {
        biased;
        _ = start.stopped() => Err(WorkerClientError::Closed),
        result = worker.wait_started() => result,
    };
    let pid = match started {
        Ok(pid) => pid,
        Err(error) => {
            worker.control().close();
            let knowledge = if matches!(error, WorkerClientError::StartFailed { .. }) {
                StartKnowledge::NotStarted
            } else {
                StartKnowledge::Unknown
            };
            // The startup owner remains tracked even if its remote observer disconnected.
            if worker.wait().await.is_err() && knowledge != StartKnowledge::NotStarted {
                command
                    .executor
                    .inner
                    .process_cleanup_failed
                    .store(true, Ordering::Release);
            }
            return Err(SpawnError {
                knowledge,
                cause: worker_error(error),
            });
        }
    };
    Ok(Launched {
        pid: Some(pid),
        stdin: worker.take_stdin(),
        stdout: worker.take_stdout(),
        stderr: worker.take_stderr(),
        owner: ProcessOwner::Supervised(worker),
    })
}

pub(super) async fn own(
    mut worker: ManagedWorker,
    executor: Arc<crate::executor::ExecutorInner>,
    mut requests: mpsc::Receiver<KillRequest>,
    cancellation: CancellationToken,
    closing: CancellationToken,
    exit: watch::Sender<Option<Result<ProcessExit, ExecutionError>>>,
    pipes: PipeOwners,
) {
    let control = worker.control();
    let mut stop_requested = false;
    let result = loop {
        tokio::select! {
            biased;
            result = worker.wait() => break result,
            request = requests.recv(), if !stop_requested => {
                // A request asks the worker to stop; only its terminal delivery proves drain.
                control.close();
                stop_requested = true;
                if let Some(request) = request { let _ = request.send(Ok(())); }
            }
            _ = cancellation.cancelled(), if !stop_requested => {
                stop_requested = true;
                control.close();
            }
            _ = closing.cancelled(), if !stop_requested => {
                stop_requested = true;
                control.close();
            }
        }
    };
    if result.is_err() {
        executor
            .process_cleanup_failed
            .store(true, Ordering::Release);
    }
    let outcome = result
        .map(|termination| match termination {
            ProcessTermination::ExitCode(code) => ProcessExit::Code(code),
            ProcessTermination::Signal(signal) => ProcessExit::Signal(signal),
        })
        .map_err(worker_error);
    let _ = exit.send_replace(Some(outcome.clone()));
    requests.close();
    while let Some(request) = requests.recv().await {
        let _ = request.send(outcome.clone().map(|_| ()));
    }
    // The worker is reaped. Pipe readers still own buffered stdout/stderr until EOF.
    if closing.is_cancelled() {
        for pipe in pipes.controls {
            pipe.close();
        }
    }
}

fn worker_error(error: WorkerClientError) -> ExecutionError {
    match error {
        WorkerClientError::StartFailed {
            os_error: Some(raw),
        } => ExecutionError::io("spawn process", std::io::Error::from_raw_os_error(raw)),
        WorkerClientError::StartCancelled | WorkerClientError::Closed => ExecutionError::Cancelled,
        error => ExecutionError::Protocol(error.to_string()),
    }
}
