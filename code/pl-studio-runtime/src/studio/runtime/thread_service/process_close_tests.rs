//! Desktop Native process retirement through the real History writer.

use super::{StudioRuntime, test_support};
use crate::studio::{
    paths::{SqliteFileMode, sqlite_file_options},
    runtime::StudioSubmitPromptRequest,
    storage::tool_task,
};
use any_agent::{
    context::{ContextContent, ResourceReader, ResourceReference},
    thread::{
        AgentHost, CoreEvent, ModelStepLimit, ThreadError, ToolOutcome, TurnInput, TurnOutcome,
        TurnState,
        task::{TaskKind, TaskRecord},
    },
};
use anyhow::{Context, Result, ensure};
use pl_model::model::{ModelDefinition, ModelTransportProfile};
use pl_provider_fixture::{
    FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_text, responses_tool_calls,
};
use pl_tool::command::ProcessManagerLifecycle;
use sea_orm::{ConnectionTrait, Database, Statement};
use serde::Deserialize as _;
use serde_json::{Value, json};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(20);
const DROP_GATE: &str = "DROP TRIGGER IF EXISTS hold_original_exec_terminal";
const MODEL: &str = "standalone-model";
const START_COMMAND: &str = r#"
    local pid = tools.exec({command="printf stdout; printf stderr >&2"})
    local waited = proc.wait(pid)
    assert(waited.code == 0, "process wait receipt: " .. json.encode(waited))
    return 'original command observed'
"#;

async fn configure_provider(home: &std::path::Path) -> Result<FixtureServer> {
    let provider = FixtureServer::start(Vec::new()).await?;
    let mut model = ModelDefinition::compatible(MODEL);
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let config = test_support::standalone_config(provider.base_url(), model)?;
    crate::config::ConfigStore::new(
        crate::config::ConfigPaths::from_config_dir(home),
        crate::config::test_config_environment(),
    )
    .save(&config)?;
    Ok(provider)
}

fn queue_program(
    provider: &mut FixtureServer,
    prompt: &str,
    call: &str,
    code: &str,
    args: Value,
    marker: &str,
    optional_finish: bool,
) {
    let index = provider.live_status().expected_steps;
    let protocol = Protocol::ResponsesHttp;
    let start = Step::prompt(
        protocol,
        prompt,
        index,
        Reply::Sse(responses_tool_calls(
            &format!("{call}-response"),
            MODEL,
            &[RealtimeToolCall {
                item_id: &format!("fc_{call}"),
                call_id: call,
                name: "run_code",
                arguments: json!({"input": format!("--! wake_ms=-1\n{}", pl_provider_fixture::source_with_args(code, &args))}).to_string(),
            }],
        )),
    );
    let finish = Step::tool_output(
        protocol,
        call,
        marker,
        index + 1,
        Reply::Sse(responses_text(
            "fixture complete",
            &format!("{call}-done"),
            MODEL,
        )),
    );
    provider.extend_script(vec![
        start,
        if optional_finish {
            finish.optional()
        } else {
            finish
        },
    ]);
}

async fn submit_read_program(
    runtime: &StudioRuntime,
    thread_id: &str,
    owner: &AgentHost,
    input_id: &str,
) -> Result<TaskRecord> {
    let mut events = owner.subscribe_events().receiver;
    let mut programs = Vec::new();
    let mut program_deliveries = Vec::new();
    runtime
        .sessions()
        .submit_prompt(StudioSubmitPromptRequest {
            thread_id: thread_id.into(),
            input: crate::StudioPromptInput {
                input_id: input_id.into(),
                text: input_id.into(),
                attachments: vec![],
            },
            options: Default::default(),
        })
        .await
        .context("submit explicit user input for the PID query")?;
    loop {
        let batch = events.recv().await?;
        for event in batch.events.iter() {
            let CoreEvent::Durable(commit) = event else {
                continue;
            };
            let effect = &commit.export.effect;
            program_deliveries.extend(
                effect
                    .deliveries
                    .iter()
                    .filter(|delivery| delivery.tool_id == "run_code")
                    .cloned(),
            );
            programs.extend(
                effect
                    .tasks
                    .iter()
                    .filter(|task| {
                        task.kind == TaskKind::Program
                            && task.tool_id == "run_code"
                            && task.status.is_terminal()
                            && effect
                                .deliveries
                                .iter()
                                .any(|delivery| delivery.call_id == task.call_id)
                    })
                    .cloned(),
            );
            let Some(turn) = effect.turn.as_ref().filter(|turn| {
                turn.input_id.as_deref() == Some(input_id) && turn.state != TurnState::Running
            }) else {
                continue;
            };
            ensure!(
                turn.state == TurnState::Finished(TurnOutcome::Completed),
                "explicit PID query {input_id} did not finish: {:?}; Program deliveries: {program_deliveries:?}",
                turn.state,
            );
            let mut matching = programs
                .into_iter()
                .filter(|task| task.turn_id == turn.turn_id);
            let program = matching
                .next()
                .context("no terminal Program for the explicit PID query")?;
            ensure!(
                matching.next().is_none(),
                "more than one Program for the explicit PID query"
            );
            runtime
                .require_session(thread_id)?
                .synchronize_observation(thread_id)
                .await?;
            return Ok(program);
        }
    }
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
    let mut endpoint = configure_provider(&home).await?;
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
    let resources = runtime.store.product().session_resources(id)?;
    let channel = session
        .projection_storage_binding(id)?
        .context("original History writer")?
        .channel
        .clone();
    let db = Database::connect(
        sqlite_file_options(
            &runtime
                .store
                .product()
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
        queue_program(
            &mut endpoint,
            "original-turn",
            "held-process-program",
            START_COMMAND,
            json!({}),
            "original command observed",
            true,
        );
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
                    Err(error) => return Err(error).context("run the original command before preserve-close"),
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
            tool_task::read(&reader, &resources, &task.id)
                .await?
                .is_none(),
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
            .await
            .context("retry original terminal History on the closing owner")?;
        assert!(
            processes.process_metadata(&task.id).await.is_none(),
            "History ACK did not reclaim the original entry"
        );
        session
            .close(id)
            .await
            .context("finish the same preserve-close after History ACK")?;
        assert_eq!(processes.lifecycle(), ProcessManagerLifecycle::Closed);
        assert!(session.observed_thread(id).is_none());
        let saved = tool_task::read(&reader, &resources, &task.id)
            .await?
            .context("durable original PID")?;
        assert_eq!(saved.task.id, task.id);
        let delivery = saved
            .delivery
            .context("durable original terminal delivery")?;
        assert!(matches!(delivery.outcome, ToolOutcome::Succeeded));
        let data = delivery.output.data().context("original process result")?;
        let details = delivery
            .output
            .details()
            .context("original capture details")?;
        for (id_key, ref_key) in [
            ("stdoutRef", "stdoutResource"),
            ("stderrRef", "stderrResource"),
        ] {
            let reference = ResourceReference::deserialize(&details["command"][ref_key])?;
            assert_eq!(data[id_key].as_str(), Some(reference.id()), "{id_key}");
        }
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

        let cold = runtime
            .ensure_thread_owner(id)
            .await
            .context("cold materialization after preserve-close")?;
        assert!(!cold.same_instance(&owner));
        assert!(matches!(
            cold.run_turn(turn("unapproved-cold-turn")).await,
            Err(ThreadError::CurrentPaused)
        ));
        queue_program(
            &mut endpoint,
            "cold-turn",
            "cold-process-program",
            r#"
            local pid = args.pid
            assert(proc.ps({pid=pid}).pid == pid)
            local waited = proc.wait(pid)
            assert(waited.code == 0, "process wait receipt: " .. json.encode(waited))
            for fd, expected in ipairs({'stdout', 'stderr'}) do
                local first = proc.read(pid, fd, {limit=2})
                local rest = proc.read(pid, fd, {cursor=first.nextCursor})
                assert(first.data .. rest.data == expected and rest.eof,
                       "fd " .. fd .. ": " .. json.encode({first, rest}))
            end
            return 'original dual streams'
        "#,
            json!({"pid": task.id}),
            "original dual streams",
            false,
        );
        let program = submit_read_program(&runtime, id, &cold, "cold-turn")
            .await
            .context("read the original PID after explicit cold input")?;
        let cold_receipt = tool_task::read(&reader, &resources, &program.id)
            .await?
            .and_then(|fact| fact.delivery)
            .with_context(|| format!("durable cold Lua result for {}", program.id))?;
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

    const DROP_REPAIR_GATE: &str = "DROP TRIGGER IF EXISTS hold_descriptor_repair";
    const GATED_COMMAND: &str = r#"
        local pid = tools.exec({
            command="printf stdout; printf stderr >&2; read -r release",
            interactive=true
        })
        local waited = proc.wait(pid)
        assert(waited.code == 0, "process wait receipt: " .. json.encode(waited))
        return 'original command observed'
    "#;
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let mut endpoint = configure_provider(&home).await?;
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
    let resources = runtime.store.product().session_resources(id)?;
    let paths = runtime.store.product().session_paths(&workspace.id, id)?;
    let db = Database::connect(
        sqlite_file_options(
            &paths.history_database(),
            SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?,
    )
    .await?;
    let mut parked_stdout = None;

    let exercise = async {
        queue_program(
            &mut endpoint,
            "archive-fault-turn",
            "archive-fault-program",
            GATED_COMMAND,
            json!({}),
            "original command observed",
            true,
        );
        let mut commits = owner.subscribe_events().receiver;
        let invocation = owner.run_turn(turn("archive-fault-turn"));
        tokio::pin!(invocation);
        let mut observed_turn = None;
        let (task, sequence) = {
            let terminal = async {
                loop {
                    let batch = commits.recv().await?;
                    for event in batch.events.iter() {
                        let CoreEvent::Durable(commit) = event else {
                            continue;
                        };
                        for task in commit
                            .export
                            .effect
                            .tasks
                            .iter()
                            .filter(|task| task.kind == TaskKind::Process)
                        {
                            if task.status.is_terminal() {
                                return Ok::<_, anyhow::Error>((task.clone(), commit.sequence));
                            }
                            if parked_stdout.is_none() {
                                processes.wait_for_registration(&task.id).await?;
                                let snapshot = processes
                                    .snapshot(&task.id, 0)
                                    .await
                                    .context("original capture paths")?;
                                let path = snapshot.capture_file;
                                let parked = path.with_extension("fixture-parked");
                                // The local executor opened both capture files before registration.
                                // Keep fd 1's inode intact but make its later archive open fail.
                                std::fs::rename(&path, &parked)?;
                                parked_stdout = Some((path, parked));
                                processes
                                    .write(&task.id, 0, b"release\n", None, Default::default())
                                    .await?;
                            }
                        }
                    }
                }
            };
            tokio::pin!(terminal);
            tokio::select! {
                terminal = &mut terminal => terminal?,
                result = &mut invocation => {
                    observed_turn = Some(result);
                    terminal.await?
                }
            }
        };
        channel.await_admitted_durable(id, sequence).await?;
        let original = tool_task::read(&reader, &resources, &task.id)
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
        let details = original_delivery
            .output
            .details()
            .context("original capture details")?;
        let stderr = ResourceReference::deserialize(&details["command"]["stderrResource"])?;
        assert_eq!(original_data["stderrRef"].as_str(), Some(stderr.id()));
        assert_eq!(
            resources.read(stderr, Default::default()).await?.as_ref(),
            b"stderr"
        );
        let original_bytes = serde_json::to_vec(&original_delivery)?;
        ensure!(
            processes.process_metadata(&task.id).await.is_some(),
            "archive failure lost the physical PID"
        );

        db.execute_unprepared(
            "CREATE TRIGGER hold_descriptor_repair BEFORE INSERT ON history_events
             WHEN NEW.kind = 'retained_resource_recorded'
              AND json_type(NEW.payload_json, '$.captureRepair') = 'object'
             BEGIN SELECT RAISE(ABORT, 'hold committed capture supplement'); END",
        )
        .await?;
        let (stdout_path, parked) = parked_stdout
            .as_ref()
            .context("fixture did not park stdout")?;
        assert_eq!(tokio::fs::read(parked).await?, b"stdout");
        std::fs::rename(parked, stdout_path)?;
        parked_stdout = None;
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
        assert!(
            tool_task::read_capture_repair(
                &reader,
                &resources,
                &task.call_id,
                ProcessCaptureStream::Stdout
            )
            .await?
            .is_none()
        );
        ensure!(
            processes.process_metadata(&task.id).await.is_some(),
            "blob write reclaimed PID before SQLite ACK"
        );

        db.execute_unprepared(DROP_REPAIR_GATE).await?;
        runtime
            .retry_thread_history(id, generation)
            .await
            .context("retry the frozen SQLite supplement")?;
        let saved = tool_task::read_capture_repair(
            &reader,
            &resources,
            &task.call_id,
            ProcessCaptureStream::Stdout,
        )
        .await?
        .context("committed stdout supplement")?;
        assert_eq!(saved.pid, task.id);
        assert_eq!(saved.domain, "workspace");
        assert_eq!(saved.stream.fd(), 1);
        assert_eq!(saved.confirmed_bytes, 6);
        assert_eq!(
            resources
                .read(saved.reference, Default::default())
                .await?
                .as_ref(),
            b"stdout"
        );
        assert!(
            tool_task::read_capture_repair(
                &reader,
                &resources,
                &task.call_id,
                ProcessCaptureStream::Stderr
            )
            .await?
            .is_none()
        );
        let reread = tool_task::read(&reader, &resources, &task.id)
            .await?
            .and_then(|original| original.delivery)
            .context("original terminal after repair")?;
        assert_eq!(serde_json::to_vec(&reread)?, original_bytes);
        let committed = db.query_one_raw(Statement::from_sql_and_values(
            sea_orm::DbBackend::Sqlite,
            "SELECT COUNT(*) AS n FROM history_events WHERE call_id = ? AND kind = 'retained_resource_recorded'
             AND json_type(payload_json, '$.captureRepair') = 'object'",
            [task.call_id.clone().into()],
        )).await?.context("capture supplement count")?.try_get::<i64>("", "n")?;
        assert_eq!(committed, 1);
        assert!(
            processes.process_metadata(&task.id).await.is_none(),
            "committed repair did not reclaim PID"
        );

        runtime
            .resume_thread_history(id, generation)
            .await
            .context("explicitly continue after the saved repair")?;
        let result = match observed_turn {
            Some(result) => result,
            None => invocation.await,
        };
        match result {
            Ok(_) | Err(ThreadError::Storage(_) | ThreadError::StoragePressure) => {}
            Err(error) => {
                return Err(error).context("settle the original Program after storage recovery");
            }
        }
        let read_program = r#"
            local pid = args.pid
            assert(proc.ps({pid=pid}).pid == pid)
            for fd, expected in ipairs({'stdout', 'stderr'}) do
                local first = proc.read(pid, fd, {limit=2})
                local rest = proc.read(pid, fd, {cursor=first.nextCursor})
                assert(first.data .. rest.data == expected and rest.eof,
                       "fd " .. fd .. ": " .. json.encode({first, rest}))
            end
            return 'repaired dual streams'
        "#;
        for (phase, live) in [("online", true), ("cold", false)] {
            let target = if live {
                owner.clone()
            } else {
                session
                    .close(id)
                    .await
                    .context("preserve-close after online capture read")?;
                let cold = runtime
                    .ensure_thread_owner(id)
                    .await
                    .context("cold materialization after capture repair")?;
                assert!(!cold.same_instance(&owner));
                cold
            };
            let call = format!("capture-repair-{phase}");
            queue_program(
                &mut endpoint,
                &call,
                &call,
                read_program,
                json!({"pid": task.id}),
                "repaired dual streams",
                false,
            );
            let program = submit_read_program(&runtime, id, &target, &call)
                .await
                .with_context(|| format!("read the repaired PID in the {phase} owner"))?;
            let receipt = tool_task::read(&reader, &resources, &program.id)
                .await?
                .and_then(|fact| fact.delivery)
                .with_context(|| format!("durable {phase} read result for {}", program.id))?;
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
    if let Some((stdout_path, parked)) = parked_stdout {
        std::fs::rename(parked, stdout_path)?;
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
