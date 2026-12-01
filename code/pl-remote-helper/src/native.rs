mod pipes;
#[cfg(target_os = "linux")]
mod supervised;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak, atomic::AtomicU64},
};

use process_wrap::tokio::ChildWrapper;
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::{
    Child, ChildStdin, ChildStdout, Command, ExecutionError, ProcessExit, SpawnError,
    StartKnowledge, Stdio,
};
use crate::{
    capture::capture_pipe,
    child::{KillRequest, PipeLifetime},
    process::{BackgroundSpawnError, spawn_background_command, wrap_background_command},
};

pub(crate) async fn spawn(command: &Command) -> Result<Child, SpawnError> {
    let cancelled = command.executor.inner.closing.child_token();
    let guard = cancelled.clone().drop_guard();
    let (result, receive) = tokio::sync::oneshot::channel();
    let owned = command.clone();
    command.executor.inner.tasks.spawn(async move {
        let child = spawn_owned(&owned, &cancelled).await;
        // A cancelled receiver drops the returned Child, which requests termination;
        // its physical owner has already been registered before this handoff.
        let _ = result.send(child);
    });
    let outcome = receive.await.map_err(|_| SpawnError {
        knowledge: StartKnowledge::Unknown,
        cause: ExecutionError::Protocol("native spawn owner ended without a result".into()),
    });
    drop(guard);
    outcome?
}

async fn spawn_owned(
    command: &Command,
    cancelled: &CancellationToken,
) -> Result<Child, SpawnError> {
    let check = || {
        if cancelled.is_cancelled() {
            Err(SpawnError {
                knowledge: StartKnowledge::NotStarted,
                cause: ExecutionError::Cancelled,
            })
        } else {
            Ok(())
        }
    };
    check()?;

    let directory = Path::new(&command.executor.target_info().initial_directory)
        .join(command.cwd.as_deref().unwrap_or("."));
    let program = if command.program.contains(std::path::MAIN_SEPARATOR)
        || (cfg!(windows) && command.program.contains('/'))
    {
        directory.join(&command.program).into_os_string()
    } else {
        command.program.clone().into()
    };
    let capture = if let Some(spec) = &command.capture {
        let stdout = tokio::fs::File::create(resolve_capture(command, &spec.stdout_path))
            .await
            .map_err(not_started)?;
        check()?;
        let stderr = tokio::fs::File::create(resolve_capture(command, &spec.stderr_path))
            .await
            .map_err(not_started)?;
        Some((stdout, stderr, Arc::new(AtomicU64::new(spec.max_bytes))))
    } else {
        None
    };
    check()?;
    #[cfg(target_os = "linux")]
    let Some(worker) = command.executor.inner.worker_executable.as_deref() else {
        let launched = spawn_native(command, program, &directory)?;
        return Ok(attach(command, capture, launched));
    };
    #[cfg(target_os = "linux")]
    let launched = supervised::spawn(worker, command, program, directory, cancelled).await?;
    #[cfg(not(target_os = "linux"))]
    let launched = spawn_native(command, program, &directory)?;
    Ok(attach(command, capture, launched))
}

struct Launched {
    owner: ProcessOwner,
    pid: Option<u32>,
    stdin: Option<crate::process::BackgroundStdin>,
    stdout: Option<crate::process::BackgroundStdout>,
    stderr: Option<crate::process::BackgroundStderr>,
}

enum ProcessOwner {
    Native(Box<dyn ChildWrapper>),
    #[cfg(target_os = "linux")]
    Supervised(crate::client::ManagedWorker),
}

fn spawn_native(
    command: &Command,
    program: std::ffi::OsString,
    directory: &Path,
) -> Result<Launched, SpawnError> {
    let mut native = tokio::process::Command::new(program);
    native.args(&command.arguments).current_dir(directory);
    native.env_clear();
    if !command.clear_environment {
        native.envs(&command.executor.inner.environment);
    }
    for (key, value) in &command.environment {
        match value {
            Some(value) => {
                native.env(key, value);
            }
            None => {
                native.env_remove(key);
            }
        }
    }
    native
        .stdin(stdio(command.stdin))
        .stdout(stdio(command.stdout))
        .stderr(stdio(command.stderr));
    let spawned =
        spawn_background_command(&mut wrap_background_command(native)).map_err(|error| {
            let knowledge = match &error {
                BackgroundSpawnError::Process(_) => StartKnowledge::NotStarted,
                BackgroundSpawnError::Stdio(_) => StartKnowledge::Started,
            };
            SpawnError {
                knowledge,
                cause: ExecutionError::io("spawn process", error.into()),
            }
        })?;
    Ok(Launched {
        pid: spawned.process.id(),
        owner: ProcessOwner::Native(spawned.process),
        stdin: spawned.stdin,
        stdout: spawned.stdout,
        stderr: spawned.stderr,
    })
}

fn attach(
    command: &Command,
    capture: Option<(tokio::fs::File, tokio::fs::File, Arc<AtomicU64>)>,
    spawned: Launched,
) -> Child {
    let notify = Arc::new(Notify::new());
    let mut lifetimes = Vec::new();
    let mut lifetime = || {
        let guard = Arc::new(PipeLifetime {
            notify: notify.clone(),
            _executor: command.executor.clone(),
            _permit: None,
        });
        lifetimes.push(Arc::downgrade(&guard));
        guard
    };
    let mut controls = Vec::new();
    let stdin = spawned.stdin.map(|io| {
        let (io, control) = pipes::writer(io, command.executor.inner.closing.clone());
        controls.push(control);
        ChildStdin {
            io: Some(Box::pin(io)),
            lifetime: Some(lifetime()),
        }
    });
    let mut stdout = spawned.stdout.map(|io| {
        let (io, control) = pipes::reader(io, command.executor.inner.closing.clone());
        controls.push(control);
        ChildStdout {
            io: Box::pin(io),
            lifetime: Some(lifetime()),
            cancel: None,
        }
    });
    let mut stderr = spawned.stderr.map(|io| {
        let (io, control) = pipes::reader(io, command.executor.inner.closing.clone());
        controls.push(control);
        ChildStdout {
            io: Box::pin(io),
            lifetime: Some(lifetime()),
            cancel: None,
        }
    });
    let cancellation = CancellationToken::new();
    let capture = capture.map(|(out_file, err_file, budget)| {
        let capture_fault = CancellationToken::new();
        let out = stdout.take().expect("validated piped stdout");
        let out_lifetime = out.lifetime.clone();
        let (out, out_done) = capture_pipe(
            Box::pin(out),
            out_file,
            budget.clone(),
            cancellation.clone(),
            &command.executor.inner.tasks,
            command.executor.inner.closing.clone(),
            capture_fault.clone(),
        );
        let err = stderr.take().expect("validated piped stderr");
        let err_lifetime = err.lifetime.clone();
        let (err, err_done) = capture_pipe(
            Box::pin(err),
            err_file,
            budget,
            cancellation.clone(),
            &command.executor.inner.tasks,
            command.executor.inner.closing.clone(),
            capture_fault,
        );
        stdout = Some(ChildStdout {
            io: out,
            lifetime: out_lifetime,
            cancel: None,
        });
        stderr = Some(ChildStdout {
            io: err,
            lifetime: err_lifetime,
            cancel: None,
        });
        (out_done, err_done)
    });
    let (exit_send, exit) = watch::channel(None);
    let (kill, requests) = mpsc::channel(8);
    let closing = command.executor.inner.closing.clone();
    let pipes = PipeOwners {
        lifetimes,
        notify,
        controls,
    };
    match spawned.owner {
        ProcessOwner::Native(process) => {
            command.executor.inner.tasks.spawn(own_process(
                process,
                requests,
                cancellation.clone(),
                closing,
                exit_send,
                pipes,
            ));
        }
        #[cfg(target_os = "linux")]
        ProcessOwner::Supervised(worker) => {
            command.executor.inner.tasks.spawn(supervised::own(
                worker,
                command.executor.inner.clone(),
                requests,
                cancellation.clone(),
                closing,
                exit_send,
                pipes,
            ));
        }
    }
    Child {
        stdin,
        stdout,
        stderr,
        pid: spawned.pid,
        exit,
        kill,
        cancellation,
        capture,
        executor: command.executor.clone(),
    }
}

fn not_started(error: std::io::Error) -> SpawnError {
    SpawnError {
        knowledge: StartKnowledge::NotStarted,
        cause: ExecutionError::io("prepare capture", error),
    }
}
fn resolve_capture(command: &Command, path: &str) -> PathBuf {
    Path::new(&command.executor.target_info().initial_directory).join(path)
}
fn stdio(value: Option<Stdio>) -> std::process::Stdio {
    match value.unwrap_or(Stdio::Null) {
        Stdio::Null => std::process::Stdio::null(),
        Stdio::Piped => std::process::Stdio::piped(),
    }
}

struct PipeOwners {
    lifetimes: Vec<Weak<PipeLifetime>>,
    notify: Arc<Notify>,
    controls: Vec<pipes::Control>,
}

async fn own_process(
    mut process: Box<dyn ChildWrapper>,
    mut requests: mpsc::Receiver<KillRequest>,
    cancellation: CancellationToken,
    closing: CancellationToken,
    exit: watch::Sender<Option<Result<ProcessExit, ExecutionError>>>,
    pipes: PipeOwners,
) {
    let mut stopping = false;
    let mut control_open = true;
    let mut io_closed = false;
    let outcome = loop {
        tokio::select! {
            result = root_wait(process.as_mut()) => break result,
            request = requests.recv(), if control_open => {
                let result = match root_try_wait(process.as_mut()) {
                    Ok(Some(status)) => { if let Some(request) = request { let _ = request.send(Ok(())); } break Ok(status); },
                    Ok(None) => process.start_kill().map_err(|error| ExecutionError::io("kill process", error)),
                    Err(error) => Err(error),
                };
                if let Some(request) = request { let _ = request.send(result); }
                else { stopping = true; control_open = false; }
            }
            _ = cancellation.cancelled(), if !stopping => { stopping = true; let _ = kill_running(process.as_mut()); }
            _ = closing.cancelled(), if !io_closed => {
                io_closed=true;
                for control in &pipes.controls {control.close();}
                if !stopping {stopping=true;let _=kill_running(process.as_mut());}
            }
        }
    };
    let wait_failed = outcome.is_err();
    exit.send_replace(Some(outcome));
    if wait_failed {
        for control in &pipes.controls {
            control.close();
        }
        // A wait error is not proof of reaping. Retain the physical owner and
        // retry only cleanup observation, without overwriting the first failure.
        loop {
            let _ = kill_running(process.as_mut());
            if root_wait(process.as_mut()).await.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    requests.close();
    while let Some(request) = requests.recv().await {
        let _ = request.send(Ok(()));
    }
    // Windows' job guard must outlive tail output held by a descendant. On Unix,
    // retaining the wrapper never sends a signal after the root has been reaped.
    while pipes
        .lifetimes
        .iter()
        .any(|guard| guard.strong_count() != 0)
    {
        tokio::select! {
            _=pipes.notify.notified()=>{},
            _=closing.cancelled()=>{for control in &pipes.controls {control.close();}break;}
        }
    }
    drop(process);
}

fn kill_running(process: &mut dyn ChildWrapper) -> Result<(), ExecutionError> {
    if root_try_wait(process)?.is_none() {
        process
            .start_kill()
            .map_err(|error| ExecutionError::io("kill process", error))?;
    }
    Ok(())
}

async fn root_wait(process: &mut dyn ChildWrapper) -> Result<ProcessExit, ExecutionError> {
    // SAFETY: only wrap_background_command constructs this fixed ProcessGroup /
    // JobObject + KillOnDrop chain. This task is its sole mutable owner; pipes
    // have already been taken. No outer wrapper wait/try_wait/kill is used, and
    // the wrapper remains alive until all pipe owners finish. Native wait only
    // reaps the root and cannot invalidate the retained job handle.
    let child = unsafe { process.try_inner_child_mut() }.ok_or_else(|| {
        ExecutionError::Protocol("background factory returned no native child".into())
    })?;
    child
        .wait()
        .await
        .map(exit_status)
        .map_err(|error| ExecutionError::io("wait root process", error))
}

fn root_try_wait(process: &mut dyn ChildWrapper) -> Result<Option<ProcessExit>, ExecutionError> {
    // SAFETY: same fixed factory chain, exclusive owner and retained wrappers as
    // root_wait. This synchronous probe never calls any wrapper wait method.
    let child = unsafe { process.try_inner_child_mut() }.ok_or_else(|| {
        ExecutionError::Protocol("background factory returned no native child".into())
    })?;
    child
        .try_wait()
        .map(|status| status.map(exit_status))
        .map_err(|error| ExecutionError::io("probe root process", error))
}

fn exit_status(status: std::process::ExitStatus) -> ProcessExit {
    if let Some(code) = status.code() {
        return ProcessExit::Code(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        ProcessExit::Signal(
            status
                .signal()
                .expect("Unix exit without code has a signal"),
        )
    }
    #[cfg(not(unix))]
    {
        unreachable!("non-Unix exit status always has a code")
    }
}
