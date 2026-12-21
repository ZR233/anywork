use super::{
    ThreadStorageSink,
    storage_fault_tests::{Fixture, spawn_live_projection_for_thread, test_thread, ticket},
};
use any_agent::{
    context::{ContextContent, ContextSource, OpaquePayload},
    model::{
        DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
        PreparedModelCall,
    },
    thread::{AgentHost, ModelStepLimit, ToolOutcome, TurnInput},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use anyhow::{Context, Result};
use pl_tool::{exec::TOOL_EXEC, lua::LuaTool, task_control};
use serde_json::{Value, json};
use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

const ORIGINAL_CALL: &str = "original-program";
const TASK_ID: &str = "task:original-program";
const QUERY: &str = "task";

#[test]
fn only_studio_publishes_opaque_tool_data_resources() -> Result<()> {
    use pl_studio_storage::history::publish_event_resources;
    use pl_studio_storage::resource_store::{FileResourceStore, LEAF_BYTES, ResourceReference};

    let root = tempfile::tempdir()?;
    let resources = FileResourceStore::new(root.path().join("resources"));
    let forged = resources
        .store_bytes_if_non_empty(b"not authorized by this event", "application/json")?
        .context("fixture resource")?;
    for size in [LEAF_BYTES, LEAF_BYTES + 1] {
        // JSON string quotes count toward the serialized leaf threshold.
        let opaque = json!("x".repeat(size - 2));
        let mut envelope = json!({"toolDataRef": forged, "toolData": opaque});
        publish_event_resources(&resources, "fixture", &mut envelope, None)?;

        if size == LEAF_BYTES {
            assert_eq!(envelope["toolData"], opaque);
            assert!(envelope.get("toolDataRef").is_none());
        } else {
            assert!(envelope.get("toolData").is_none());
            let reference: ResourceReference =
                serde_json::from_value(envelope["toolDataRef"].clone())?;
            assert_ne!(reference.id(), forged.id());
            assert_eq!(reference.media_type(), "application/json");
            assert_eq!(reference.byte_len(), size as u64);
            let path = root.path().join("resources").join(
                reference
                    .id()
                    .strip_prefix(pl_studio_storage::resource_store::RESOURCE_ID_PREFIX)
                    .context("resource prefix")?,
            );
            assert_eq!(std::fs::read(path)?, serde_json::to_vec(&opaque)?);
        }
    }
    let mut envelope = json!({"toolDataRef": forged});
    publish_event_resources(&resources, "fixture", &mut envelope, None)?;
    assert!(envelope.get("toolDataRef").is_none());
    Ok(())
}

#[tokio::test]
async fn exec_and_patch_publish_distinct_streams_and_structured_files() -> Result<()> {
    use any_agent::thread::{ToolDelivery, ToolDeliveryTarget};
    use pl_studio_storage::history::publish_event_resources;
    use pl_studio_storage::resource_store::{FileResourceStore, ResourceReference};

    let root = tempfile::tempdir()?;
    let resources = FileResourceStore::new(root.path().join("resources"));
    let stdout = resources
        .retain_bytes(Arc::from(b"out\n".as_slice()), "text/plain")
        .await?;
    let stderr = resources
        .retain_bytes(Arc::from(b"err\n".as_slice()), "text/plain")
        .await?;
    let delivery = |name: &str, output| ToolDelivery {
        target: ToolDeliveryTarget::CallResult,
        call_id: format!("call:{name}"),
        tool_id: name.to_owned(),
        output,
        delivered_context: Vec::new(),
        outcome: ToolOutcome::Succeeded,
        cancellation_cause: None,
    };
    let mut exec = json!({"arguments":"{\"command\":\"example\"}","result":"brief preview"});
    publish_event_resources(
        &resources,
        "exec",
        &mut exec,
        Some(&delivery(
            "exec",
            ToolOutput::json(json!({"status":"timed_out"}))
                .with_details(json!({"command":{"stdoutResource":stdout,"stderrResource":stderr}})),
        )),
    )?;
    assert_eq!(exec["command"], "example");
    assert_eq!(exec["timedOut"], true);
    for (key, expected, text) in [
        ("stdoutRef", stdout, "out\n"),
        ("stderrRef", stderr, "err\n"),
    ] {
        let reference: ResourceReference = serde_json::from_value(exec[key].clone())?;
        assert_eq!(reference, expected);
        assert_eq!(
            resources
                .read_range(&reference, 0, 32)
                .await?
                .text
                .as_deref(),
            Some(text)
        );
    }

    let patch = "*** Begin Patch\n*** Add File: a.txt\n+hello\n*** End Patch";
    let files = json!([{"path":"a.txt","op":"add","addedLines":1,"removedLines":0}]);
    let mut payload = json!({"arguments":patch});
    publish_event_resources(
        &resources,
        "apply_patch",
        &mut payload,
        Some(&delivery(
            "apply_patch",
            ToolOutput::json(json!({"files":files})),
        )),
    )?;
    assert!(payload.get("arguments").is_none());
    assert_eq!(payload["files"], files);
    let reference: ResourceReference = serde_json::from_value(payload["patchRef"].clone())?;
    assert_eq!(
        resources
            .read_range(&reference, 0, 1024)
            .await?
            .text
            .as_deref(),
        Some(patch)
    );
    Ok(())
}

struct Script {
    cursor: usize,
}

impl ModelSession for Script {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let turn = &request.turn_id;
        let completed = request.context.records.iter().any(|record| {
            record.turn_id.as_ref() == Some(turn)
                && matches!(record.source, ContextSource::ToolResult { .. })
        });
        let tool_calls = if completed {
            vec![]
        } else {
            let (call_id, tool_id, format, source) = if turn == "run-original" {
                (
                    ORIGINAL_CALL.into(),
                    "run_code",
                    "text/plain",
                    "--! wake_ms=-1\n--! max_output_bytes=128\nreturn tools.exec({}).stdout".into(),
                )
            } else {
                (
                    format!("query:{turn}"),
                    QUERY,
                    "application/json",
                    json!({"op":"read","id":TASK_ID,"cursor":self.cursor}).to_string(),
                )
            };
            vec![ModelToolCall {
                presentation_contract: None,
                rejection: None,
                call_id,
                tool_id: tool_id.into(),
                arguments: OpaquePayload::new(format, 1, source).unwrap(),
            }]
        };
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: vec![ContextContent::Text {
                    text: "fixture model".into(),
                }],
                tool_calls,
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

struct CommandResult {
    executions: Arc<AtomicUsize>,
    result: ToolOutput,
}

impl pl_agent_tool::Tool for CommandResult {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: LazyLock<pl_agent_tool::ToolDefinition> = LazyLock::new(|| {
            pl_agent_tool::ToolDefinition::json(
                TOOL_EXEC,
                "Counted command result",
                json!({"type":"object"}),
            )
            .unwrap()
        });
        &DEFINITION
    }

    async fn execute(&self, _: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        self.executions.fetch_add(1, Ordering::Relaxed);
        Ok(self.result.clone())
    }
}

async fn run_turn(owner: &AgentHost, turn: &str) -> Result<()> {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        owner.run_turn(TurnInput {
            turn_id: turn.into(),
            attempt_prefix: turn.into(),
            content: vec![ContextContent::Text {
                text: "query original".into(),
            }],
            max_model_steps: ModelStepLimit::Limited(3.try_into().unwrap()),
            cancellation: CancellationToken::new(),
        }),
    )
    .await??;
    Ok(())
}

fn query_page(owner: &AgentHost, turn: &str) -> Result<Value> {
    let context = owner.snapshot().context.clone();
    let call_id = format!("query:{turn}");
    let data = context
        .records
        .iter()
        .find_map(|record| {
            let ContextSource::ToolResult {
                call_id: observed,
                tool_id,
            } = &record.source
            else {
                return None;
            };
            (observed == &call_id && tool_id == QUERY)
                .then(|| record.tool_data.as_value())
                .flatten()
        })
        .context("query tool did not publish program data")?;
    assert_eq!(data["id"], TASK_ID);
    assert_eq!(data["terminal"], true);
    Ok(data.clone())
}

async fn finish_history(sink: &ThreadStorageSink, id: &str, sequence: u64) -> Result<()> {
    let channel = sink.channel();
    let mut updates = channel.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let error = updates.borrow_and_update().error.clone();
            if let Some(error) = error {
                anyhow::bail!("History handoff failed: {error}");
            }
            if channel.handoff_ticket() >= sequence {
                break;
            }
            updates.changed().await?;
        }
        channel.await_handoff_durable(id, sequence).await
    })
    .await??;
    channel.stop_and_join().await
}

#[tokio::test]
async fn tool_result_attached_history_preserves_pages_and_command_resources_after_reopen()
-> Result<()> {
    let id = "attached-command-result";
    let fixture = Fixture::new(id).await?;
    let paths = fixture.store.product().registered_session_paths(id)?;
    let resources =
        pl_studio_storage::resource_store::FileResourceStore::new(paths.root().join("resources"));
    let stdout_bytes = b"complete retained stdout\0";
    let stderr_bytes = b"complete retained stderr\n";
    let stdout = resources
        .retain_bytes(Arc::from(stdout_bytes.as_slice()), "text/plain")
        .await?;
    let stderr = resources
        .retain_bytes(Arc::from(stderr_bytes.as_slice()), "text/plain")
        .await?;
    let long_stdout = "🧭".repeat(9000);
    let result = ToolOutput::from_data(
        json!({"stdout":long_stdout,"stderr":""}),
        vec![ContextContent::Text {
            text: "short model preview".into(),
        }],
    )
    .with_details(
        json!({"command":{"exitCode":0,"stdoutResource":stdout,"stderrResource":stderr}}),
    );
    let executions = Arc::new(AtomicUsize::new(0));
    let owner =
        AgentHost::start_current(id.into(), Some(DynModelSession::new(Script { cursor: 0 })))?;
    owner
        .attach_history(fixture.sink.clone().into_storage().persistence_link())
        .await?;
    let projector = spawn_live_projection_for_thread(fixture.store.clone(), id);
    let command = any_agent::tool::opaque::RuntimeTool::new(CommandResult {
        executions: executions.clone(),
        result: result.clone(),
    });
    let command = Registration::prepare(TOOL_EXEC.into(), command.definition().clone(), true)?
        .attach(command);
    owner
        .register_tools(crate::test_fixture_binding_host::native_tools(
            LuaTool::new(),
            [command],
        ))
        .await?;
    run_turn(&owner, "run-original").await?;
    let mut snapshots = owner.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while let Some(snapshot) = snapshots.next().await {
            if let Some(task) = snapshot
                .terminal_tasks
                .iter()
                .find(|task| task.id == TASK_ID)
            {
                assert_eq!(task.status, task_control::TaskStatus::Succeeded);
                return Ok(());
            }
        }
        anyhow::bail!("owner closed before the Program finished")
    })
    .await??;
    run_turn(&owner, "active-read").await?;
    let first = query_page(&owner, "active-read")?;
    let cursor = usize::try_from(
        first["nextCursor"]
            .as_u64()
            .context("missing continuation")?,
    )?;
    assert_eq!(first["cursor"], 0);
    assert_eq!(executions.load(Ordering::Relaxed), 1);

    owner.close().await?;
    let current = owner.capture_current(CancellationToken::new()).await?;
    assert!(current.state.deliveries.is_empty());
    let current_file =
        crate::agent_host::current_file::current_file(paths.root().to_owned(), id.into());
    current_file.save(current).await?;
    finish_history(&fixture.sink, id, owner.snapshot().commit_sequence).await?;
    projector.await?;
    drop(owner);
    let history = fixture.store.history(id).await?;
    history.close().await?;
    drop(history);
    drop(fixture.sink);
    drop(fixture.projection);

    let cold_reader = crate::history::HistoryStore::open_reader(
        paths.history_database(),
        id,
        crate::history::HistoryLimits::default(),
    )
    .await?;
    let program = pl_studio_storage::thread_writer::tool_task::read_by_call(
        &cold_reader,
        &resources,
        ORIGINAL_CALL,
    )
    .await?
    .and_then(|saved| saved.delivery)
    .context("missing Program result in reopened history")?;
    assert!(matches!(program.outcome, ToolOutcome::Succeeded));
    assert_eq!(
        program
            .output
            .data()
            .and_then(|data| data["output"].as_str()),
        Some(long_stdout.as_str())
    );
    let expected = serde_json::to_string(program.output.result())?;
    assert!(cursor <= 32_768 && cursor < expected.len() && expected.is_char_boundary(cursor));
    assert_eq!(first["content"].as_str(), Some(&expected[..cursor]));
    let command_call = program
        .output
        .details()
        .and_then(|details| details["nestedCallIds"][0].as_str())
        .context("Program did not record its command call")?;
    let saved_command = pl_studio_storage::thread_writer::tool_task::read_by_call(
        &cold_reader,
        &resources,
        command_call,
    )
    .await?
    .and_then(|saved| saved.delivery)
    .context("missing original command result in reopened history")?;
    assert_eq!(saved_command.output, result);
    for (resource, bytes) in [
        (stdout, stdout_bytes.as_slice()),
        (stderr, stderr_bytes.as_slice()),
    ] {
        assert_eq!(
            {
                use any_agent::context::ResourceReader;
                let reference = pl_studio_storage::thread_writer::resources::find_retained(
                    &cold_reader,
                    &resources,
                    resource.id(),
                )
                .await?
                .context("missing ownership proof")?;
                resources
                    .read(reference, Default::default())
                    .await?
                    .to_vec()
            },
            bytes
        );
    }
    cold_reader.close().await;

    let cold_sink = ThreadStorageSink::new(fixture.store.clone(), test_thread(id)).await?;
    let current = current_file
        .read(crate::agent_host::current_file::CurrentRead::Strict)
        .await?
        .context("cold Current is absent")?;
    let cold = AgentHost::restore_current(current, Some(DynModelSession::new(Script { cursor })))?;
    cold.attach_history(cold_sink.clone().into_storage().persistence_link())
        .await?;
    let reprojector = spawn_live_projection_for_thread(fixture.store.clone(), id);
    cold.register_tools(crate::test_fixture_binding_host::native_tools(
        LuaTool::new(),
        [],
    ))
    .await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        cold.resume_current(
            "cold-read".into(),
            ModelStepLimit::Limited(3.try_into().unwrap()),
            CancellationToken::new(),
        ),
    )
    .await??;
    let second = query_page(&cold, "cold-read")?;
    assert_eq!(second["content"].as_str(), Some(&expected[cursor..]));
    assert!(second["nextCursor"].is_null());
    assert_eq!(second["cursor"], cursor);
    assert_eq!(executions.load(Ordering::Relaxed), 1);
    cold.close().await?;
    finish_history(&cold_sink, id, cold.snapshot().commit_sequence).await?;
    reprojector.await?;
    Ok(())
}

#[tokio::test]
async fn cold_process_archive_repair_appends_only_resource_facts() -> Result<()> {
    use crate::history::{
        HistoryDemand, HistoryEventKind, HistoryEventsQuery, HistoryLimits, HistoryStore,
    };
    use any_agent::{
        context::{AgentMessageKind, ContextRecord},
        thread::{
            ToolDelivery, ToolDeliveryTarget,
            cold::OutputRepair,
            history_sink::HistoryColdReader,
            inbox::{InboxRecord, InboxRecords, ThreadMessage},
            journal::ContextChange,
            task::{LifetimeOwner, TaskAcknowledgement, TaskKind, TaskRecord, TaskStatus},
        },
    };
    use pl_studio_session::thread_projection::order::{tool_background_started_id, tool_id};

    let id = "cold-process-archive-repair";
    let mut fixture = Fixture::new(id).await?;
    let paths = fixture.store.product().registered_session_paths(id)?;
    let resources =
        pl_studio_storage::resource_store::FileResourceStore::new(paths.root().join("resources"));
    let channel = fixture.sink.channel().clone();
    let history = fixture.store.history(id).await?;
    let frozen_task =
        |call_id: &str, tool_id: &str, kind, started_sequence| -> Result<TaskRecord> {
            Ok(TaskRecord {
                id: format!("task:{call_id}"),
                kind,
                lifetime_owner: LifetimeOwner::Thread,
                origin_program_id: None,
                process_domain: None,
                wake_interval: None,
                started_at_ms: Some(started_sequence * 1000),
                finished_at_ms: None,
                call_id: call_id.into(),
                tool_id: tool_id.into(),
                turn_id: "original-turn".into(),
                parent_call_id: None,
                invocation: Some(ModelToolCall {
                    arguments: OpaquePayload::new("application/json", 1, "{}")?,
                    call_id: call_id.into(),
                    tool_id: tool_id.into(),
                    presentation_contract: None,
                    rejection: None,
                }),
                revision: 1,
                status: TaskStatus::Running,
                cancel_requested: false,
                external_epoch: None,
                acknowledgement: None,
                started_sequence: Some(started_sequence),
            })
        };

    let mut program = frozen_task(ORIGINAL_CALL, "run_code", TaskKind::Program, 1)?;
    let ack = ContextRecord {
        id: format!("task-receipt:{}", program.call_id),
        turn_id: Some(program.turn_id.clone()),
        source: ContextSource::ToolResult {
            call_id: program.call_id.clone(),
            tool_id: program.tool_id.clone(),
        },
        content: vec![ContextContent::Text {
            text: r#"{"status":"running","id":"task:original-program"}"#.into(),
        }],
        tool_calls: Vec::new(),
        tool_data: Default::default(),
    };
    program.acknowledgement = Some(TaskAcknowledgement {
        record_id: ack.id.clone(),
        context_revision: 1,
    });
    let mut started = ticket(id, 1);
    let export = Arc::make_mut(&mut started);
    export
        .state
        .tasks
        .insert(program.id.clone(), program.clone());
    export.state.context.revision = 1;
    export.state.context.records = [ack].into();
    let effect = Arc::make_mut(&mut export.effect);
    effect.tasks = Arc::from([program.clone()]);
    effect.context = Some(ContextChange::Append {
        revision: 1,
        records: export.state.context.records.clone(),
    });
    fixture.handoff(&started).await?;

    let mut process = frozen_task("nested:old-process", TOOL_EXEC, TaskKind::Process, 2)?;
    process.parent_call_id = Some(program.call_id.clone());
    process.origin_program_id = Some(program.id.clone());
    process.process_domain = Some("local".into());
    let mut started = ticket(id, 2);
    let export = Arc::make_mut(&mut started);
    export.state.tasks = [
        (program.id.clone(), program.clone()),
        (process.id.clone(), process.clone()),
    ]
    .into();
    Arc::make_mut(&mut export.effect).tasks = Arc::from([process.clone()]);
    fixture.handoff(&started).await?;

    let notice = |task: &TaskRecord, sequence| -> Result<InboxRecord> {
        Ok(InboxRecord {
            sequence,
            message: ThreadMessage {
                id: format!("task-result:{}", task.id),
                source_id: task.id.clone(),
                kind: AgentMessageKind::Report,
                payload: OpaquePayload::new(
                    "pl.core.tool-result-reference",
                    1,
                    task.call_id.as_str(),
                )?,
                context: vec![ContextContent::Text {
                    text: json!({"event":"task_completed","id":task.id,"status":task.status})
                        .to_string()
                        .into(),
                }],
            },
        })
    };
    let inbox = |records: Vec<InboxRecord>| {
        let mut inbox = InboxRecords::default();
        for record in records {
            assert!(
                inbox.insert(record),
                "fixture inbox records must keep strictly increasing sequences"
            );
        }
        inbox
    };
    program.status = TaskStatus::Succeeded;
    program.finished_at_ms = Some(3000);
    program.revision += 1;
    let program_notice = notice(&program, 1)?;
    let program_delivery = ToolDelivery {
        target: ToolDeliveryTarget::Inbox {
            message_id: program_notice.message.id.clone(),
        },
        call_id: program.call_id.clone(),
        tool_id: program.tool_id.clone(),
        output: ToolOutput::json(json!({"result":"Program returned"})),
        delivered_context: program_notice.message.context.clone(),
        outcome: ToolOutcome::Succeeded,
        cancellation_cause: None,
    };
    let mut terminal = ticket(id, 3);
    let export = Arc::make_mut(&mut terminal);
    export
        .state
        .tasks
        .insert(process.id.clone(), process.clone());
    export.state.terminal_tasks = Arc::from([program.clone()]);
    export.state.deliveries = Arc::from([program_delivery.clone()]);
    export.state.inbox = inbox(vec![program_notice.clone()]);
    let effect = Arc::make_mut(&mut export.effect);
    effect.tasks = Arc::from([program.clone()]);
    effect.deliveries = export.state.deliveries.clone();
    effect.inbox = export.state.inbox.to_vec().into();
    fixture.handoff(&terminal).await?;

    process.status = TaskStatus::TimedOut;
    process.finished_at_ms = Some(4000);
    process.cancel_requested = true;
    process.revision += 1;
    let process_notice = notice(&process, 2)?;
    let process_output = ToolOutput::json(json!({"stdout":"原始 🧭","stderr":"timed out"}));
    let process_delivery = ToolDelivery {
        target: ToolDeliveryTarget::Nested {
            parent_call_id: program.call_id.clone(),
        },
        call_id: process.call_id.clone(),
        tool_id: process.tool_id.clone(),
        output: process_output.clone(),
        delivered_context: Vec::new(),
        outcome: ToolOutcome::TimedOut,
        cancellation_cause: None,
    };
    let mut terminal = ticket(id, 4);
    let export = Arc::make_mut(&mut terminal);
    export.state.terminal_tasks = Arc::from([program.clone(), process.clone()]);
    export.state.deliveries = Arc::from([process_delivery]);
    export.state.inbox = inbox(vec![program_notice, process_notice.clone()]);
    let effect = Arc::make_mut(&mut export.effect);
    effect.tasks = Arc::from([process.clone()]);
    effect.deliveries = export.state.deliveries.clone();
    effect.inbox = Arc::from([process_notice.clone()]);
    fixture.handoff(&terminal).await?;

    let mut consumed = ticket(id, 5);
    let export = Arc::make_mut(&mut consumed);
    export.state.terminal_tasks = Arc::from([program.clone(), process.clone()]);
    export.state.inbox = terminal.state.inbox.clone();
    Arc::make_mut(&mut export.effect).consumed_messages = Some(2);
    fixture.handoff(&consumed).await?;
    let timeout = std::time::Duration::from_secs(10);
    tokio::time::timeout(timeout, channel.await_handoff_durable(id, 5)).await??;
    let process_id = tool_id(&process.call_id);
    let saved = fixture
        .sink
        .read_saved_tool_task(id, &process.id)
        .await?
        .context("original Process task")?;
    assert_eq!(saved.task, process);
    assert_eq!(
        saved.delivery.context("original Process delivery")?.output,
        process_output
    );

    let demand = HistoryDemand {
        max_rows: 64,
        max_bytes: 256 * 1024,
    };
    let reader = history.reader();
    let before = reader
        .events_page(HistoryEventsQuery::AllEvents, None, None, demand)
        .await?;
    assert!(before.next.is_none());
    assert!(before.entries.iter().any(|event| {
        event.event_id == tool_background_started_id(&program.call_id)
            && event.kind == HistoryEventKind::ToolBackgrounded
    }));
    assert_eq!(
        before
            .entries
            .iter()
            .filter(|event| {
                event.message_id.as_deref() == Some(process_notice.message.id.as_str())
            })
            .count(),
        1
    );
    let receipt = reader
        .committed_tool_receipt_ref(process.call_id.clone(), process_id.clone())
        .await?
        .context("original Process receipt")?;
    assert!(reader.timeline_resource(receipt.id()).await?.is_none());
    let original_bytes = pl_studio_storage::thread_writer::resources::read_material(
        &resources,
        &serde_json::to_value(&receipt)?,
        None,
    )
    .await?
    .context("original Process bytes")?;
    reader.close().await;

    let mut repairs = Vec::new();
    for (sequence, bytes, terminal_tasks) in [
        (6, b"full stdout\0".as_slice(), Arc::from([process.clone()])),
        (7, b"full stderr\n".as_slice(), Arc::from([])),
    ] {
        let reference = resources
            .retain_bytes(Arc::from(bytes), "text/plain")
            .await?;
        let mut repair = ticket(id, sequence);
        let export = Arc::make_mut(&mut repair);
        export.state.terminal_tasks = terminal_tasks;
        Arc::make_mut(&mut export.effect).delivery_repairs = Arc::from([OutputRepair {
            call_id: process.call_id.clone(),
            reference: reference.clone(),
        }]);
        fixture.sink.admit_export(id, repair.clone())?;
        assert!(channel.subscribe().borrow().committed_sequence < sequence);
        let prepared = fixture.project(&repair)?;
        assert!(prepared.history_events.is_empty());
        assert_eq!(prepared.retained_resources.len(), 1);
        repairs.push((reference, bytes));
    }
    tokio::time::timeout(timeout, fixture.finish(7)).await??;
    history.close().await?;
    drop(history);

    let reader =
        HistoryStore::open_reader(paths.history_database(), id, HistoryLimits::default()).await?;
    let after = reader
        .events_page(HistoryEventsQuery::AllEvents, None, None, demand)
        .await?;
    assert!(after.next.is_none());
    let (added, originals): (Vec<_>, Vec<_>) = after
        .entries
        .into_iter()
        .partition(|event| event.kind == HistoryEventKind::RetainedResourceRecorded);
    assert_eq!(originals, before.entries);
    assert_eq!(added.len(), repairs.len());
    for (reference, bytes) in repairs {
        let fact = added
            .iter()
            .find(|event| event.entity_id.as_deref() == Some(reference.id()))
            .context("archive repair event")?;
        assert_eq!(fact.call_id.as_deref(), Some(process.call_id.as_str()));
        assert_eq!(fact.turn_id.as_deref(), Some(process.turn_id.as_str()));
        assert_eq!(
            {
                use any_agent::context::ResourceReader;
                let reference = pl_studio_storage::thread_writer::resources::find_retained(
                    &reader,
                    &resources,
                    reference.id(),
                )
                .await?
                .context("missing ownership proof")?;
                resources
                    .read(reference, Default::default())
                    .await?
                    .to_vec()
            },
            bytes
        );
    }
    assert_eq!(
        reader
            .committed_tool_receipt_ref(process.call_id.clone(), process_id)
            .await?,
        Some(receipt.clone())
    );
    assert_eq!(
        pl_studio_storage::thread_writer::resources::read_material(
            &resources,
            &serde_json::to_value(&receipt)?,
            None
        )
        .await?,
        Some(original_bytes)
    );
    let saved_program =
        pl_studio_storage::thread_writer::tool_task::read(&reader, &resources, &program.id)
            .await?
            .and_then(|saved| saved.delivery)
            .context("original Program terminal result")?;
    assert_eq!(saved_program.output, program_delivery.output);
    assert_eq!(
        saved_program.delivered_context,
        program_delivery.delivered_context
    );
    reader.close().await;
    Ok(())
}
