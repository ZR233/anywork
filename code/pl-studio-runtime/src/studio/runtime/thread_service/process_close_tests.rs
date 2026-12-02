//! Desktop Native process retirement through the real History writer.

use super::{StudioRuntime, test_support};
use crate::studio::{
    paths::{SqliteFileMode, sqlite_file_options},
    storage::tool_task,
};
use any_agent::{
    context::{ContextContent, OpaquePayload},
    model::{
        DynModelSession, Model, ModelError, ModelFactory, ModelRequest, ModelSession,
        ModelStepOutput, ModelToolCall, PreparedModelCall,
    },
    thread::{
        AgentHost, CoreEvent, ModelStepLimit, ThreadError, ToolOutcome, TurnInput, task::TaskKind,
    },
};
use anyhow::{Context, Result, ensure};
use pl_tool::command::ProcessManagerLifecycle;
use sea_orm::{ConnectionTrait, Database, Statement};
use serde_json::{Value, json};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(20);
const DROP_GATE: &str = "DROP TRIGGER IF EXISTS hold_original_exec_terminal";

#[derive(Clone)]
struct Program(Option<ModelToolCall>);

impl Model for Program {
    async fn open_session(&self) -> Result<DynModelSession, ModelError> {
        Ok(DynModelSession::new(self.clone()))
    }
}

impl ModelSession for Program {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let (tool_calls, content) = match self.0.take() {
            Some(call) => (vec![call], Vec::new()),
            None => (
                Vec::new(),
                vec![ContextContent::Text {
                    text: "fixture complete".into(),
                }],
            ),
        };
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                tool_calls,
                content,
                turn_action: Default::default(),
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

async fn install_program(owner: &AgentHost, call_id: &str, code: &str, args: Value) -> Result<()> {
    let call = ModelToolCall {
        call_id: call_id.into(),
        tool_id: "run_code".into(),
        arguments: OpaquePayload::new(
            "application/json",
            1,
            json!({"code": code, "args": args, "wakeIntervalMs": -1}).to_string(),
        )?,
        presentation_contract: None,
        rejection: None,
    };
    owner
        .replace_model(ModelFactory::new(Program(Some(call))))
        .await?;
    Ok(())
}

fn turn(id: &str) -> TurnInput {
    TurnInput {
        turn_id: id.into(),
        attempt_prefix: id.into(),
        content: vec![ContextContent::Text { text: id.into() }],
        max_model_steps: ModelStepLimit::Unlimited,
        cancellation: Default::default(),
    }
}

#[tokio::test]
async fn preserve_close_keeps_original_process_until_sqlite_retries_its_terminal() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let endpoint = test_support::configure(&home).await?;
    let project = temp.path().join("project");
    tokio::fs::create_dir(&project).await?;
    let runtime = StudioRuntime::initialize(test_support::options(&home)).await?;
    let workspace = runtime.open_project(&project).await?;
    let thread = runtime
        .create_thread_with_id("original-process-close", &workspace.id, "process close")
        .await?;
    let id = &thread.id;
    let owner = runtime.ensure_thread_owner(id).await?;
    let session = runtime.require_session(id)?;
    let processes = session
        .native_resources(&owner)?
        .binding()
        .context("physical tool binding")?
        .lifetime
        .commands
        .clone();
    let history = runtime.store.history(id).await?;
    let reader = history.reader();
    let channel = session
        .projection_storage_binding(id)?
        .context("original History writer")?
        .channel
        .clone();
    let db = Database::connect(
        sqlite_file_options(
            &runtime
                .store
                .session_paths(&workspace.id, id)?
                .history_database(),
            SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?,
    )
    .await?;
    db.execute_unprepared(
        "CREATE TRIGGER hold_original_exec_terminal BEFORE INSERT ON history_events
         WHEN NEW.kind = 'tool_completed' AND NEW.tool_name = 'exec'
         BEGIN SELECT RAISE(ABORT, 'hold original Process terminal'); END",
    )
    .await?;

    let exercise = async {
        install_program(
            &owner,
            "held-process-program",
            r#"
            local pid = tools.exec({command="printf stdout; printf stderr >&2"})
            assert(proc.wait(pid).code == 0)
            return pid
        "#,
            json!({}),
        )
        .await?;
        let mut history_status = channel.subscribe();
        let mut commits = owner.subscribe_events().receiver;
        let fault = async {
            loop {
                let status = history_status.borrow_and_update().clone();
                if status.fault.is_some() {
                    return Ok::<_, anyhow::Error>(status);
                }
                history_status.changed().await?;
            }
        };
        tokio::pin!(fault);
        let run = owner.run_turn(turn("original-turn"));
        tokio::pin!(run);
        let blocked = tokio::select! {
            status = &mut fault => status?,
            result = &mut run => {
                match result {
                    Ok(_) | Err(ThreadError::Storage(_) | ThreadError::StoragePressure) => {}
                    Err(error) => return Err(error.into()),
                }
                fault.await?
            }
        };
        ensure!(
            blocked
                .error
                .as_deref()
                .is_some_and(|error| error.contains("hold original Process terminal")),
            "expected SQLite terminal write fault, got {blocked:?}"
        );
        let task = 'original: loop {
            let batch = commits.recv().await?;
            for event in batch.events.iter() {
                if let CoreEvent::Durable(commit) = event
                    && let Some(task) =
                        commit.export.effect.tasks.iter().find(|task| {
                            task.kind == TaskKind::Process && task.status.is_terminal()
                        })
                {
                    break 'original task.clone();
                }
            }
        };
        ensure!(
            tool_task::read(&reader, &task.id).await?.is_none(),
            "terminal receipt escaped the SQL gate"
        );
        ensure!(
            processes.process_metadata(&task.id).await.is_some(),
            "entry missing before close"
        );

        ensure!(
            session.close(id).await.is_err(),
            "desktop preserve-close accepted an undurable terminal"
        );
        ensure!(
            session
                .observed_thread(id)
                .is_some_and(|current| current.same_instance(&owner)),
            "failed close must keep the original Native owner"
        );
        let lifecycle = processes.lifecycle();
        ensure!(
            lifecycle == ProcessManagerLifecycle::Closing,
            "failed preserve-close left the physical manager {lifecycle:?}, expected its retained Closing state"
        );
        let physical = processes
            .snapshot(&task.id, 0)
            .await
            .context("failed close lost the original physical entry")?;
        assert_eq!(tokio::fs::read(physical.capture_file).await?, b"stdout");
        assert_eq!(
            tokio::fs::read(physical.stderr_capture_file).await?,
            b"stderr"
        );

        db.execute_unprepared(DROP_GATE).await?;
        runtime
            .retry_thread_history(id, blocked.fault_generation)
            .await?;
        assert!(
            processes.process_metadata(&task.id).await.is_none(),
            "History ACK did not reclaim the original entry"
        );
        session.close(id).await?;
        assert_eq!(processes.lifecycle(), ProcessManagerLifecycle::Closed);
        assert!(session.observed_thread(id).is_none());
        let saved = tool_task::read(&reader, &task.id)
            .await?
            .context("durable original PID")?;
        assert_eq!(saved.task.id, task.id);
        let delivery = saved
            .delivery
            .context("durable original terminal delivery")?;
        assert!(matches!(delivery.outcome, ToolOutcome::Succeeded));
        let count = db
            .query_one_raw(Statement::from_sql_and_values(
                sea_orm::DbBackend::Sqlite,
                "SELECT COUNT(*) AS n FROM history_events WHERE kind = 'tool_completed' AND call_id = ?",
                [task.call_id.into()],
            ))
            .await?
            .context("terminal count")?
            .try_get::<i64>("", "n")?;
        assert_eq!(count, 1);

        let cold = runtime.ensure_thread_owner(id).await?;
        assert!(!cold.same_instance(&owner));
        install_program(
            &cold,
            "cold-process-program",
            r#"
            local pid = args.pid
            assert(proc.ps({pid=pid}).pid == pid)
            assert(proc.wait(pid).code == 0)
            for fd, expected in ipairs({'stdout', 'stderr'}) do
                local first = proc.read(pid, fd, {limit=2})
                local rest = proc.read(pid, fd, {cursor=first.nextCursor})
                assert(first.data .. rest.data == expected and rest.eof)
            end
            return 'original dual streams'
        "#,
            json!({"pid": task.id}),
        )
        .await?;
        cold.run_turn(turn("cold-turn")).await?;
        runtime
            .require_session(id)?
            .synchronize_observation(id)
            .await?;
        let cold_receipt = tool_task::read_by_call(&reader, "cold-process-program")
            .await?
            .and_then(|fact| fact.delivery)
            .context("durable cold Lua result")?;
        assert!(
            matches!(cold_receipt.outcome, ToolOutcome::Succeeded),
            "{cold_receipt:?}"
        );
        assert_eq!(
            cold_receipt
                .output
                .data()
                .context("cold Lua author result")?["output"],
            "original dual streams"
        );
        Ok::<_, anyhow::Error>(())
    };
    let result = tokio::time::timeout(TIMEOUT, exercise).await;
    db.execute_unprepared(DROP_GATE).await?;
    reader.close().await;
    db.close().await?;
    let stopped = runtime.shutdown_runtime().await;
    let fixture = endpoint.finish().await;
    result??;
    stopped?;
    fixture?;
    Ok(())
}

#[tokio::test]
async fn single_capture_repair_waits_for_sqlite_and_reads_by_the_original_fd() -> Result<()> {
    use any_agent::thread::cold::ProcessCaptureStream;
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::symlink;

    const DROP_REPAIR_GATE: &str = "DROP TRIGGER IF EXISTS hold_descriptor_repair";
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let endpoint = test_support::configure(&home).await?;
    let project = temp.path().join("project");
    tokio::fs::create_dir(&project).await?;
    let runtime = StudioRuntime::initialize(test_support::options(&home)).await?;
    let workspace = runtime.open_project(&project).await?;
    let thread = runtime
        .create_thread_with_id(
            "repair-original-descriptor",
            &workspace.id,
            "capture repair",
        )
        .await?;
    let id = &thread.id;
    let owner = runtime.ensure_thread_owner(id).await?;
    let session = runtime.require_session(id)?;
    let processes = session
        .native_resources(&owner)?
        .binding()
        .context("physical tool binding")?
        .lifetime
        .commands
        .clone();
    let channel = session
        .projection_storage_binding(id)?
        .context("original History writer")?
        .channel
        .clone();
    let history = runtime.store.history(id).await?;
    let reader = history.reader();
    let paths = runtime.store.session_paths(&workspace.id, id)?;
    let db = Database::connect(
        sqlite_file_options(
            &paths.history_database(),
            SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?,
    )
    .await?;
    let stdout_path = paths
        .resources_dir()
        .join(hex::encode(Sha256::digest(b"stdout")));
    tokio::fs::create_dir_all(paths.resources_dir()).await?;
    symlink("missing-fixture-target", &stdout_path)?;

    let exercise = async {
        install_program(
            &owner,
            "archive-fault-program",
            r#"
            local pid = tools.exec({command="printf stdout; printf stderr >&2"})
            proc.wait(pid)
            return pid
        "#,
            json!({}),
        )
        .await?;
        let mut commits = owner.subscribe_events().receiver;
        let terminal = async {
            loop {
                let batch = commits.recv().await?;
                for event in batch.events.iter() {
                    if let CoreEvent::Durable(commit) = event
                        && let Some(task) = commit.export.effect.tasks.iter().find(|task| {
                            task.kind == TaskKind::Process && task.status.is_terminal()
                        })
                    {
                        return Ok::<_, anyhow::Error>((task.clone(), commit.sequence));
                    }
                }
            }
        };
        tokio::pin!(terminal);
        let invocation = owner.run_turn(turn("archive-fault-turn"));
        tokio::pin!(invocation);
        let mut observed_turn = None;
        let (task, sequence) = tokio::select! {
            terminal = &mut terminal => terminal?,
            result = &mut invocation => {
                observed_turn = Some(result);
                terminal.await?
            }
        };
        channel.await_admitted_durable(id, sequence).await?;
        let original = tool_task::read(&reader, &task.id)
            .await?
            .context("original terminal")?;
        let original_delivery = original.delivery.context("original failed delivery")?;
        assert!(matches!(original_delivery.outcome, ToolOutcome::Failed(_)));
        let original_data = original_delivery
            .output
            .data()
            .context("original process result")?;
        assert_eq!(original_data["pid"], task.id);
        assert!(original_data["stdoutRef"].is_null());
        assert!(original_data["stderrRef"].is_string());
        let original_bytes = serde_json::to_vec(&original_delivery)?;
        ensure!(
            processes.process_metadata(&task.id).await.is_some(),
            "archive failure lost the physical PID"
        );

        db.execute_unprepared(
            "CREATE TRIGGER hold_descriptor_repair BEFORE INSERT ON history_events
             WHEN NEW.kind = 'retained_resource_recorded'
              AND instr(NEW.payload_json, 'native.process-capture-repair.v1') > 0
             BEGIN SELECT RAISE(ABORT, 'hold committed capture supplement'); END",
        )
        .await?;
        tokio::fs::remove_file(&stdout_path).await?;
        let mut updates = channel.subscribe();
        match owner.retry_output_storage().await {
            Ok(()) | Err(ThreadError::Storage(_)) => {}
            Err(error) => return Err(error.into()),
        }
        let generation = loop {
            let status = updates.borrow_and_update().clone();
            if status.fault.is_some() {
                ensure!(
                    status
                        .error
                        .as_deref()
                        .is_some_and(|error| error.contains("hold committed capture supplement")),
                    "expected SQLite repair write fault, got {status:?}"
                );
                break status.fault_generation;
            }
            updates.changed().await?;
        };
        assert_eq!(tokio::fs::read(&stdout_path).await?, b"stdout");
        assert!(
            tool_task::read_capture_repair(&reader, &task.call_id, ProcessCaptureStream::Stdout)
                .await?
                .is_none()
        );
        ensure!(
            processes.process_metadata(&task.id).await.is_some(),
            "blob write reclaimed PID before SQLite ACK"
        );

        db.execute_unprepared(DROP_REPAIR_GATE).await?;
        runtime.retry_thread_history(id, generation).await?;
        let saved =
            tool_task::read_capture_repair(&reader, &task.call_id, ProcessCaptureStream::Stdout)
                .await?
                .context("committed stdout supplement")?;
        assert_eq!(saved.pid, task.id);
        assert_eq!(saved.domain, "workspace");
        assert_eq!(saved.stream.fd(), 1);
        assert_eq!(saved.confirmed_bytes, 6);
        assert!(
            tool_task::read_capture_repair(&reader, &task.call_id, ProcessCaptureStream::Stderr)
                .await?
                .is_none()
        );
        let reread = tool_task::read(&reader, &task.id)
            .await?
            .and_then(|original| original.delivery)
            .context("original terminal after repair")?;
        assert_eq!(serde_json::to_vec(&reread)?, original_bytes);
        let committed = db.query_one_raw(Statement::from_sql_and_values(
            sea_orm::DbBackend::Sqlite,
            "SELECT COUNT(*) AS n FROM history_events WHERE call_id = ? AND kind = 'retained_resource_recorded'
             AND instr(payload_json, 'native.process-capture-repair.v1') > 0",
            [task.call_id.clone().into()],
        )).await?.context("capture supplement count")?.try_get::<i64>("", "n")?;
        assert_eq!(committed, 1);
        assert!(
            processes.process_metadata(&task.id).await.is_none(),
            "committed repair did not reclaim PID"
        );

        runtime.resume_thread_history(id, generation).await?;
        let result = match observed_turn {
            Some(result) => result,
            None => invocation.await,
        };
        match result {
            Ok(_) | Err(ThreadError::Storage(_) | ThreadError::StoragePressure) => {}
            Err(error) => return Err(error.into()),
        }
        let read_program = r#"
            local pid = args.pid
            assert(proc.ps({pid=pid}).pid == pid)
            for fd, expected in ipairs({'stdout', 'stderr'}) do
                local first = proc.read(pid, fd, {limit=2})
                local rest = proc.read(pid, fd, {cursor=first.nextCursor})
                assert(first.data .. rest.data == expected and rest.eof)
            end
            return 'repaired dual streams'
        "#;
        for (phase, live) in [("online", true), ("cold", false)] {
            let target = if live {
                owner.clone()
            } else {
                session.close(id).await?;
                let cold = runtime.ensure_thread_owner(id).await?;
                assert!(!cold.same_instance(&owner));
                cold
            };
            let call = format!("capture-repair-{phase}");
            install_program(&target, &call, read_program, json!({"pid": task.id})).await?;
            target.run_turn(turn(&call)).await?;
            runtime
                .require_session(id)?
                .synchronize_observation(id)
                .await?;
            let receipt = tool_task::read_by_call(&reader, &call)
                .await?
                .and_then(|fact| fact.delivery)
                .context("durable read result")?;
            assert!(
                matches!(receipt.outcome, ToolOutcome::Succeeded),
                "{receipt:?}"
            );
            assert_eq!(
                receipt.output.data().context("Lua author result")?["output"],
                "repaired dual streams"
            );
        }
        Ok::<_, anyhow::Error>(())
    };
    let result = tokio::time::timeout(TIMEOUT, exercise).await;
    db.execute_unprepared(DROP_REPAIR_GATE).await?;
    if stdout_path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_symlink())
    {
        tokio::fs::remove_file(&stdout_path).await?;
    }
    reader.close().await;
    db.close().await?;
    let stopped = runtime.shutdown_runtime().await;
    let fixture = endpoint.finish().await;
    result??;
    stopped?;
    fixture?;
    Ok(())
}
