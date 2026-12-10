use super::storage_fault_tests::{
    Fixture, live_projection, ready, test_thread, ticket, visible_input_ticket,
};
use super::*;
use crate::history::{HistoryDemand, HistoryEventsQuery, HistoryLimits};
use any_agent::thread::{ToolDeliveryTarget, history_sink::HistorySink};
use pl_studio_protocol::run_capture::RunLedgerSource;
use sea_orm::{ConnectionTrait, Database};

#[tokio::test]
#[cfg(feature = "current-migration")]
async fn saved_tool_catalog_v2_prepares_both_catalogs_and_preserves_exact_source() -> Result<()> {
    use crate::agent_host::current_file::CurrentFile;
    use crate::studio::thread_factory::recovery::load_current_for_recovery;
    use any_agent::thread::current::{CURRENT_SCHEMA_VERSION, ThreadCurrent};
    use pl_agent_tool::InputFormat;
    use serde_json::json;

    let original = include_bytes!("../../../../agent_host/current_file/current_v2.json");
    let directory = tempfile::tempdir()?;
    let store = StudioStore::open(directory.path().join("data/studio.sqlite")).await?;
    let thread = test_thread("saved-tool-catalog");
    super::storage_fault_tests::register_test_thread(&store, &thread).await?;
    let session = store.registered_session_paths(&thread.id)?;
    std::fs::create_dir_all(session.root())?;
    let path = session.current_file();
    let backups = session.root().join("migration-backups");
    let backup = backups.join("current-tool-declaration-v2/current.original.json");
    std::fs::write(&path, original)?;
    assert!(store.load_current_read_only(&thread).await.is_err());
    let file = CurrentFile::new(session.root().to_path_buf(), thread.id.clone());
    let (prepared, exact) = file.prepare_legacy(original.to_vec()).await?;
    assert_eq!(exact, original.as_slice());
    assert_eq!(prepared.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(prepared.snapshot_revision, 23);
    let offered = &prepared.model_call.as_ref().unwrap().tools[0];
    assert_eq!(offered.tool_id, "offered-internal");
    assert_eq!(offered.definition.name(), "lookup");
    assert_eq!(
        offered.definition.input(),
        &InputFormat::JsonSchema(json!({"type":"object","x-input":42}))
    );
    assert_eq!(
        offered.definition.output_schema(),
        Some(&json!({"type":"string","x-output":17}))
    );
    assert!(offered.allow_programmatic);
    assert_eq!(
        offered.presentation_contract.as_ref().unwrap().as_str(),
        "opaque.lookup@17"
    );
    let discovered = &prepared.state.discovered_tools[0];
    assert_eq!(discovered.tool_id, "discovered-internal");
    assert_eq!(discovered.definition.name(), "note");
    assert_eq!(discovered.definition.input(), &InputFormat::Text);
    assert!(!discovered.allow_programmatic);
    assert_eq!(discovered.presentation_contract, None);
    assert_eq!(std::fs::read(&path)?, original.as_slice());
    assert!(!backups.exists());

    let mut invalid: serde_json::Value = serde_json::from_slice(original)?;
    invalid["state"]["discoveredTools"][0]["declaration"]["version"] = 99.into();
    let invalid = serde_json::to_vec(&invalid)?;
    std::fs::write(&path, &invalid)?;
    assert!(load_current_for_recovery(&store, &thread).await.is_err());
    assert_eq!(std::fs::read(&path)?, invalid);
    assert!(!backups.exists());

    std::fs::write(&path, original)?;
    std::fs::create_dir_all(backup.parent().unwrap())?;
    std::fs::write(&backup, b"another original")?;
    assert!(load_current_for_recovery(&store, &thread).await.is_err());
    assert_eq!(std::fs::read(&path)?, original.as_slice());
    assert_eq!(std::fs::read(&backup)?, b"another original");
    std::fs::remove_file(&backup)?;
    load_current_for_recovery(&store, &thread)
        .await?
        .context("upgraded Current")?;
    let published = ThreadCurrent::from_json(&std::fs::read(path)?, &thread.id)?;
    assert_eq!(
        serde_json::to_value(published)?,
        serde_json::to_value(prepared)?
    );
    assert_eq!(std::fs::read(backup)?, original.as_slice());
    assert!(!session.history_database().exists());
    Ok(())
}

#[tokio::test]
#[cfg(feature = "current-migration")]
async fn tool_result_current_production_recovery_upgrades_legacy_bytes_once() -> Result<()> {
    use crate::studio::thread_factory::recovery::load_current_for_recovery;
    use any_agent::thread::current::{CURRENT_SCHEMA_VERSION, RuntimeEpoch, ThreadCurrent};

    let directory = tempfile::tempdir()?;
    let store = StudioStore::open(directory.path().join("data/studio.sqlite")).await?;
    let thread = test_thread("legacy-current-recovery");
    super::storage_fault_tests::register_test_thread(&store, &thread).await?;
    let session = store.registered_session_paths(&thread.id)?;
    let before = ThreadCurrent::new(thread.id.clone(), RuntimeEpoch::new());
    let mut legacy = serde_json::to_value(&before)?;
    legacy["schemaVersion"] = 1.into();
    legacy["snapshotRevision"] = 19.into();
    legacy["state"]["discoveredTools"] = serde_json::json!([{
        "toolId": "v1-tool", "declaration": {"format": "pl.model.tool-spec", "version": 1,
            "content": r#"{"kind":"custom","name":"old","description":"Original","format":{"type":"text"}}"#}
    }]);
    let original = serde_json::to_vec_pretty(&legacy)?;
    let backup = session
        .root()
        .join("migration-backups/current-tool-result-v1/current.original.json");
    std::fs::create_dir_all(session.root())?;
    std::fs::write(session.current_file(), &original)?;
    assert!(store.load_current_read_only(&thread).await.is_err());
    assert_eq!(std::fs::read(session.current_file())?, original);
    assert!(!backup.exists());

    let recovered = load_current_for_recovery(&store, &thread)
        .await?
        .context("missing legacy Current")?;
    assert_eq!(recovered.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(recovered.snapshot_revision, 19);
    assert_eq!(recovered.saved_runtime_epoch, before.saved_runtime_epoch);
    assert_eq!(recovered.state.context, before.state.context);
    assert_eq!(recovered.state.discovered_tools[0].definition.name(), "old");
    let published = std::fs::read(session.current_file())?;
    assert_eq!(std::fs::read(&backup)?, original);
    assert!(load_current_for_recovery(&store, &thread).await?.is_some());
    assert_eq!(std::fs::read(session.current_file())?, published);
    assert_eq!(std::fs::read(backup)?, original);
    assert!(!session.history_database().exists());
    assert!(
        store
            .thread_persistence()
            .conversation_store(&thread.id)
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn tool_result_remains_queryable_after_current_releases_delivery() -> Result<()> {
    assert_saved_tool_payload_is_queryable(ToolDeliveryTarget::CallResult, None).await
}

#[tokio::test]
async fn tool_result_background_remains_queryable_after_release() -> Result<()> {
    assert_saved_tool_payload_is_queryable(
        ToolDeliveryTarget::Inbox {
            message_id: "task-result:1".into(),
        },
        None,
    )
    .await
}

#[tokio::test]
async fn tool_result_cancellation_cause_survives_current_and_history_cold_read() -> Result<()> {
    assert_saved_tool_payload_is_queryable(
        ToolDeliveryTarget::CallResult,
        Some("original operation failed before cancellation"),
    )
    .await
}

#[tokio::test]
async fn tool_result_lookup_ends_on_projection_failure_and_writer_close() -> Result<()> {
    for (id, failure) in [
        (
            "receipt-projection-failed",
            Some("controlled projection failure"),
        ),
        ("receipt-writer-stopped", None),
    ] {
        let fixture = Fixture::new(id).await?;
        let channel = &fixture.sink.0.channel;
        fixture.sink.admit(id, ticket(id, 1))?;
        let read = fixture.sink.read_saved_tool_task(id, "task:missing");
        tokio::pin!(read);
        wait_for_receipt_cut(&fixture.sink, read.as_mut(), 1).await?;
        if let Some(message) = failure {
            channel.fail_projection(1, message.to_owned());
        } else {
            channel.stop_and_join_for_deletion().await?;
        }
        let error = tokio::time::timeout(Duration::from_secs(5), read)
            .await?
            .expect_err("lookup must report the durability failure");
        let diagnostic = error.to_string();
        if let Some(message) = failure {
            assert!(diagnostic.contains(message), "{error}");
            channel.stop_and_join_for_deletion().await?;
        } else {
            // The writer can publish its exit before the lookup observes the stop token.
            assert!(
                diagnostic.contains("history stopped before becoming durable through 1")
                    || (diagnostic.contains("history did not become durable through 1")
                        && diagnostic.contains("history writer unavailable")),
                "{error}"
            );
        }
        fixture.sink.0.history.clone().close().await?;
    }
    Ok(())
}

async fn wait_for_receipt_cut(
    sink: &ThreadStorageSink,
    mut read: std::pin::Pin<&mut impl Future<Output: std::fmt::Debug>>,
    cut: u64,
) -> Result<()> {
    tokio::time::timeout(
        Duration::from_secs(5),
        std::future::poll_fn(|cx| {
            use std::task::Poll;
            if let Poll::Ready(outcome) = read.as_mut().poll(cx) {
                panic!("lookup settled before its admitted prefix was processed: {outcome:?}");
            }
            // Observe the flush request on the lookup's own wakeups, with projection paused.
            if lock_progress(&sink.0).flush_target == cut {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }),
    )
    .await?;
    Ok(())
}

async fn assert_saved_tool_payload_is_queryable(
    target: ToolDeliveryTarget,
    cancellation_message: Option<&str>,
) -> Result<()> {
    use any_agent::{
        context::{AgentMessageKind, ContextContent, OpaquePayload},
        model::ModelToolCall,
        thread::{
            ToolDelivery, ToolOutcome,
            inbox::{InboxRecord, ThreadMessage},
            task::{LifetimeOwner, TaskAcknowledgement, TaskKind, TaskRecord, TaskStatus},
        },
        tool::{ToolFailureKind, ToolOutput, opaque::ToolError},
    };

    let mut fixture = Fixture::new("retained-tool-result").await?;
    let id = fixture.sink.0.thread_id.clone();
    let data = serde_json::json!({
        "output": "完整原始结果🧭".repeat(2048),
        "modelOutputBytes": 128,
        "error": null,
        "nestedCallIds": [],
    });
    let content = vec![ContextContent::Text {
        text: "short presentation".into(),
    }];
    let details = cancellation_message.map(|_| serde_json::json!({"archive": ["author receipt"]}));
    let cancelled = cancellation_message.is_some();
    let (status, outcome, delivered_context) = if cancelled {
        (TaskStatus::Cancelled, ToolOutcome::Cancelled, Vec::new())
    } else {
        (
            TaskStatus::Succeeded,
            ToolOutcome::Succeeded,
            content.clone(),
        )
    };
    let task = TaskRecord {
        id: "task:original-tool".into(),
        kind: TaskKind::Tool,
        lifetime_owner: LifetimeOwner::Thread,
        origin_program_id: None,
        process_domain: None,
        wake_interval: None,
        started_at_ms: None,
        finished_at_ms: None,
        call_id: "original-tool".into(),
        tool_id: "exec".into(),
        turn_id: "original-turn".into(),
        parent_call_id: None,
        invocation: Some(ModelToolCall {
            call_id: "original-tool".into(),
            tool_id: "exec".into(),
            arguments: OpaquePayload::new("application/json", 1, "{}")?,
            rejection: None,
            presentation_contract: None,
        }),
        revision: 2,
        status,
        cancel_requested: cancelled,
        external_epoch: None,
        acknowledgement: matches!(target, ToolDeliveryTarget::Inbox { .. }).then(|| {
            TaskAcknowledgement {
                record_id: "task-receipt:0".into(),
                context_revision: 1,
            }
        }),
        started_sequence: Some(1),
    };
    let mut output = ToolOutput::from_data(data.clone(), content.clone());
    if let Some(details) = &details {
        output = output.with_details(details.clone());
    }
    let cancellation_cause = cancellation_message.map(|message| {
        Arc::new(ToolError::operation(
            std::io::Error::other(message),
            output.clone(),
        ))
    });
    let delivery = ToolDelivery {
        target,
        call_id: task.call_id.clone(),
        tool_id: task.tool_id.clone(),
        output,
        delivered_context: delivered_context.clone(),
        outcome,
        cancellation_cause,
    };
    let assert_delivery = |saved: &ToolDelivery| -> Result<()> {
        assert_eq!(saved.call_id, task.call_id);
        assert_eq!(saved.tool_id, task.tool_id);
        assert_eq!(saved.output.data(), Some(&data));
        assert_eq!(saved.output.details(), details.as_ref());
        assert_eq!(saved.output.content(), content);
        assert_eq!(saved.delivered_context, delivered_context);
        match cancellation_message {
            Some(message) => {
                assert!(matches!(saved.outcome, ToolOutcome::Cancelled));
                let cause = saved
                    .cancellation_cause
                    .as_deref()
                    .context("missing cancellation cause")?;
                assert_eq!(cause.kind(), ToolFailureKind::Operation);
                assert_eq!(cause.to_string(), message);
            }
            None => {
                assert!(matches!(saved.outcome, ToolOutcome::Succeeded));
                assert!(saved.cancellation_cause.is_none());
            }
        }
        Ok(())
    };
    let mut write = ticket(&id, 1);
    let export = Arc::make_mut(&mut write);
    let effect = Arc::make_mut(&mut export.effect);
    if let ToolDeliveryTarget::Inbox { message_id } = &delivery.target {
        let inbox = Arc::from([InboxRecord {
            sequence: 1,
            message: ThreadMessage {
                id: message_id.clone(),
                source_id: task.id.clone(),
                kind: AgentMessageKind::Report,
                payload: OpaquePayload::new(
                    "pl.core.tool-result-reference",
                    1,
                    task.call_id.as_str(),
                )?,
                context: delivery.delivered_context.clone(),
            },
        }]);
        export.state.inbox = Arc::clone(&inbox);
        effect.inbox = inbox;
    }
    export.state.terminal_tasks = Arc::from([task.clone()]);
    let deliveries = Arc::from([delivery]);
    export.state.deliveries = Arc::clone(&deliveries);
    effect.tasks = Arc::from([task.clone()]);
    effect.deliveries = Arc::clone(&deliveries);
    let history = fixture.sink.0.history.clone();
    let channel = Arc::clone(&fixture.sink.0.channel);
    // Leave the live projection paused after the channel takes ownership of the original.
    fixture.sink.admit(&id, write)?;
    let status = channel.subscribe().borrow().clone();
    assert_eq!(status.admitted_sequence, 1);
    assert_eq!(status.committed_sequence, 0);
    assert_eq!(channel.handoff_ticket(), 0);
    assert!(
        crate::studio::storage::tool_task::read(
            &history.reader(),
            &fixture.sink.0.resources,
            &task.id
        )
        .await?
        .is_none()
    );
    assert!(
        fixture
            .sink
            .read_saved_tool_task("foreign-thread", &task.id)
            .await
            .is_err()
    );

    let lookup_sink = fixture.sink.clone();
    let live = lookup_sink.read_saved_tool_task(&id, &task.id);
    tokio::pin!(live);
    // The HistoryReader runs SQLite work in a separate task. Admit the later effect while
    // the first lookup is pending, before it can request a durability barrier.
    assert!(futures::poll!(live.as_mut()).is_pending());
    assert_eq!(lock_progress(&lookup_sink.0).flush_target, 0);
    fixture.sink.admit(&id, ticket(&id, 2))?;
    wait_for_receipt_cut(&lookup_sink, live.as_mut(), 1).await?;
    let original = channel
        .next_unprojected()
        .context("missing admitted original")?;
    fixture.project(&original)?;
    let live_result = tokio::time::timeout(Duration::from_secs(10), live)
        .await??
        .context("admitted original was lost before commit")?;
    assert_eq!(live_result.task, task);
    let status = channel.subscribe().borrow().clone();
    assert_eq!(status.admitted_sequence, 2);
    assert_eq!(status.committed_sequence, 1);
    let later = channel.next_unprojected().context("missing later effect")?;
    fixture.project(&later)?;
    fixture.finish(2).await?;
    history.close().await?;
    drop(history);

    let mut current = any_agent::thread::current::ThreadCurrent::new(
        id.clone(),
        any_agent::thread::current::RuntimeEpoch::new(),
    );
    current.state.tasks.insert(task.id.clone(), task.clone());
    let paths = fixture.store.registered_session_paths(&id)?;
    let current_file =
        crate::agent_host::current_file::CurrentFile::new(paths.root().to_owned(), id.clone());
    if cancelled {
        current.state.deliveries = deliveries;
        current_file.save(current).await?;
        current = current_file
            .load()
            .await?
            .context("missing persisted Current")?;
        let [pending] = current.state.deliveries.as_ref() else {
            panic!("expected one pending Current delivery");
        };
        assert_delivery(pending)?;
        current.state.deliveries = Arc::from([]);
    }
    current_file.save(current).await?;
    assert!(
        current_file
            .load()
            .await?
            .unwrap()
            .state
            .deliveries
            .is_empty()
    );

    let reader = crate::history::HistoryStore::open_reader(
        paths.history_database(),
        &id,
        crate::history::HistoryLimits::default(),
    )
    .await?;
    let saved =
        crate::studio::storage::tool_task::read(&reader, &fixture.sink.0.resources, &task.id)
            .await?
            .context("completed task must be read from its original History fact")?;
    assert_eq!(saved.task, task);
    assert_eq!(
        crate::studio::storage::tool_task::read(&reader, &fixture.sink.0.resources, &task.call_id)
            .await?
            .unwrap()
            .task,
        task
    );
    assert_delivery(&saved.delivery.context("complete original tool delivery")?)?;
    assert!(
        crate::studio::storage::tool_task::read(&reader, &fixture.sink.0.resources, "task:unknown")
            .await?
            .is_none()
    );
    reader.close().await;
    Ok(())
}

fn sqlite_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[tokio::test]
async fn resume_feedback_uses_operation_sources_and_immutable_original_receipts() -> Result<()> {
    use any_agent::thread::{ContinuationDisposition, ContinuationOperation, ResumeRequest};
    let id = "resume-history";
    let mut fixture = Fixture::new(id).await?;
    let mut operation = ContinuationOperation {
        request: ResumeRequest {
            operation_id: "resume-once".into(),
            expected_continuation_token: "original-token".into(),
            request_digest: Some("original-route".into()),
        },
        acceptance_epoch: any_agent::thread::current::RuntimeEpoch::new(),
        execution_id: "reserved-execution".into(),
        turn_id: "reserved-turn".into(),
        accepted_revision: 1,
        disposition: ContinuationDisposition::Scheduled,
    };
    for (sequence, disposition) in [
        (1, ContinuationDisposition::Scheduled),
        (2, ContinuationDisposition::Effective),
    ] {
        operation.disposition = disposition;
        let mut export = (*ticket(id, sequence)).clone();
        export
            .state
            .continuation_operations
            .push_back(operation.clone());
        Arc::make_mut(&mut export.effect).continuations = Arc::from([operation.clone()]);
        Arc::make_mut(&mut export.effect).committed_at = sequence as i64;
        fixture.handoff(&Arc::new(export)).await?;
    }
    fixture.finish(2).await?;
    let reader = fixture.store.history(id).await?.reader();
    let page = reader
        .events_page(
            HistoryEventsQuery::AllEvents,
            None,
            None,
            HistoryDemand {
                max_rows: 32,
                max_bytes: 64 * 1024,
            },
        )
        .await?;
    let mut events: Vec<_> = page
        .entries
        .into_iter()
        .filter(|event| matches!(&event.source, Some(crate::HistorySource::Operation { operation_id }) if operation_id == "resume-once"))
        .collect();
    events.sort_by_key(|event| event.seq);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, crate::HistoryEventKind::SourceStarted);
    assert_eq!(events[1].kind, crate::HistoryEventKind::SourceEnded);
    for (event, expected) in events.iter().zip([
        ContinuationDisposition::Scheduled,
        ContinuationDisposition::Effective,
    ]) {
        assert_eq!(event.entity_id.as_deref(), Some("resume-once"));
        assert_eq!(event.turn_id.as_deref(), Some("reserved-turn"));
        let detail = reader
            .read_event(
                event.event_id.clone(),
                HistoryDemand {
                    max_rows: 1,
                    max_bytes: 64 * 1024,
                },
            )
            .await?;
        let document: serde_json::Value = serde_json::from_str(&detail.payload_json)?;
        let bytes = crate::studio::history_resources::read_material(
            &fixture.sink.0.resources,
            &document["content"]["payload"],
            Some(64 * 1024),
        )
        .await?
        .context("immutable resume payload")?;
        let payload: any_agent::context::OpaquePayload = serde_json::from_slice(&bytes)?;
        assert_eq!(payload.format(), "pl.core.resume-operation");
        let saved: ContinuationOperation = serde_json::from_str(payload.content())?;
        assert_eq!(saved.request, operation.request);
        assert_eq!(saved.acceptance_epoch, operation.acceptance_epoch);
        assert_eq!(saved.execution_id, operation.execution_id);
        assert_eq!(saved.accepted_revision, 1);
        assert_eq!(saved.disposition, expected);
    }
    reader.close().await;
    Ok(())
}

fn normalized_event_body(bytes: &[u8]) -> Option<serde_json::Value> {
    fn strip_admission_ids(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Array(values) => {
                for value in values {
                    strip_admission_ids(value);
                }
            }
            serde_json::Value::Object(values) => {
                values.remove("bodyId");
                for value in values.values_mut() {
                    strip_admission_ids(value);
                }
            }
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
    }

    let mut value = serde_json::from_slice(bytes).ok()?;
    strip_admission_ids(&mut value);
    Some(value)
}

#[tokio::test]
async fn rejecting_one_prepared_event_exposes_no_prefix_of_its_effect() -> Result<()> {
    let mut fixture = Fixture::new("whole-effect-admission").await?;
    let channel = fixture.sink.0.channel.clone();
    let lease = channel.step_lock.lock().await;
    let write = visible_input_ticket("whole-effect-admission", 1, "input")?;
    fixture
        .sink
        .admit(&fixture.sink.0.thread_id, write.clone())?;
    let prepared = fixture.projection.prepare_committed(
        (&fixture.sink.0.desktop().thread).into(),
        &write.effect,
        &write.state,
    )?;
    let mut rejected = (*prepared).clone();
    let mut events = rejected.history_events.to_vec();
    let first = events.first_mut().context("input completion")?;
    // Basic run/source candidates are valid. A later atomic candidate is rejected.
    first.event_id.clear();
    rejected.history_events = Arc::from(events);
    assert!(channel.prepare(Arc::new(rejected)));
    channel.request_flush(1);
    let selected = ready(fixture.select(Instant::now()));
    let history = fixture.sink.0.history.clone();
    let reader = history.reader();
    assert_eq!(reader.capture_position().await?.1, 0);

    assert!(batch::persist(&fixture.sink.0, &selected).await.is_err());
    assert_eq!(
        reader.capture_position().await?.1,
        0,
        "a rejected effect leaked its run/source prefix"
    );
    assert_eq!(
        channel.subscribe().borrow().queued_records,
        1,
        "rejection discarded the reliable effect"
    );
    reader.close().await;
    drop(lease);
    channel.stop_and_join_for_deletion().await?;
    Ok(())
}

#[tokio::test]
async fn queue_retention_is_charged_once_and_released_only_after_flush() -> Result<()> {
    let mut fixture = Fixture::new("queue-retention").await?;
    let id = fixture.sink.0.thread_id.clone();
    let process = fixture.sink.0.channel.process_bytes.clone();
    let baseline = process.load(Ordering::Acquire);
    let write = visible_input_ticket(&id, 1, "queue-input")?;
    fixture.sink.admit(&id, write.clone())?;
    let admitted = process.load(Ordering::Acquire);
    let status = fixture.sink.0.channel.subscribe().borrow().clone();
    assert_eq!(status.queued_records, 1);
    assert!(status.queued_bytes > 0);
    assert!(admitted > baseline);

    let prepared = fixture.handoff(&write).await?;
    assert!(prepared.retained_bytes() > 0);
    let handed_off = process.load(Ordering::Acquire);
    assert!(
        handed_off <= admitted,
        "projection handoff must transfer, not add, the reliable charge"
    );
    assert_eq!(
        fixture.sink.0.channel.subscribe().borrow().queued_records,
        1,
        "the original admission remains queued until the database commit"
    );

    fixture.finish(1).await?;
    let resident_index = fixture.sink.0.channel.order_index.retained_bytes();
    assert_eq!(process.load(Ordering::Acquire), baseline + resident_index);
    assert_eq!(
        fixture.sink.0.channel.subscribe().borrow().queued_records,
        0
    );
    assert_eq!(
        fixture.sink.0.channel.subscribe().borrow().queued_bytes,
        resident_index,
    );
    Ok(())
}

#[tokio::test]
async fn reprojecting_an_unchanged_effect_keeps_semantics_before_admission() -> Result<()> {
    let mut fixture = Fixture::new("stable-payload").await?;
    let write = visible_input_ticket("stable-payload", 9, "stable-input")?;
    let first = fixture.projection.prepare_committed(
        (&fixture.sink.0.desktop().thread).into(),
        &write.effect,
        &write.state,
    )?;
    let second = fixture.projection.prepare_committed(
        (&fixture.sink.0.desktop().thread).into(),
        &write.effect,
        &write.state,
    )?;
    assert_eq!(first.history_events.len(), second.history_events.len());
    for (first, second) in first
        .history_events
        .iter()
        .zip(second.history_events.iter())
    {
        // Fresh projection passes must retain the same event semantics. The SQL retry
        // regression below also protects the exact immutable event and resource identities.
        assert_eq!(first.event_id, second.event_id);
        assert_eq!(first.kind, second.kind);
        assert_eq!(first.timeline_role, second.timeline_role);
        assert_eq!(first.entity_id, second.entity_id);
        assert_eq!(first.payload_schema, second.payload_schema);
        match (
            normalized_event_body(first.payload_json.as_bytes()),
            normalized_event_body(second.payload_json.as_bytes()),
        ) {
            (Some(first_json), Some(second_json)) => assert_eq!(first_json, second_json),
            _ => assert_eq!(first.payload_json, second.payload_json),
        }
    }
    fixture.sink.0.channel.stop_and_join_for_deletion().await?;
    Ok(())
}

#[tokio::test]
async fn sql_failure_rolls_back_and_retries_the_same_frozen_events_and_resource_refs() -> Result<()>
{
    let id = "batch-atomic-retry";
    let mut fixture = Fixture::new(id).await?;
    let first = visible_input_ticket(id, 1, "input-1")?;
    fixture.handoff(&first).await?;
    fixture.sink.0.channel.await_handoff_durable(id, 1).await?;

    let path = fixture
        .store
        .session_paths("project-test", id)?
        .history_database();
    let db = Database::connect(
        crate::studio::paths::sqlite_file_options(
            &path,
            crate::studio::paths::SqliteFileMode::Create,
            |options| options,
        )
        .await?,
    )
    .await?;
    let second = visible_input_ticket(id, 2, "input-2")?;
    let third = visible_input_ticket(id, 3, "input-3")?;
    let prepared_second = fixture.handoff(&second).await?;
    let prepared_third = fixture.handoff(&third).await?;
    let rejected_event = prepared_third.history_events[0].event_id.clone();
    db.execute_unprepared(&format!(
        "CREATE TRIGGER reject_third_effect BEFORE INSERT ON history_events \
         WHEN NEW.event_id = {} BEGIN \
         SELECT RAISE(ABORT, 'reject third batch member'); END",
        sqlite_literal(&rejected_event)
    ))
    .await?;

    let channel = fixture.sink.0.channel.clone();
    let mut status = channel.subscribe();
    channel.request_flush(3);
    while status.borrow_and_update().fault.is_none() {
        status.changed().await?;
    }
    let generation = status.borrow().fault_generation;
    let reader = fixture.store.history(id).await?.reader();
    let rolled_back = prepared_second.history_events[0].event_id.clone();
    assert!(matches!(
        reader
            .read_event(
                rolled_back,
                crate::history::HistoryDemand {
                    max_rows: 1,
                    max_bytes: 64 * 1024
                }
            )
            .await,
        Err(crate::history::HistoryError::NotFound(_))
    ));

    let gate = channel.step_lock.lock().await;
    let fourth = ticket(id, 4);
    fixture.sink.admit(id, fourth.clone())?;
    let retried = ready(fixture.select(Instant::now()));
    assert_eq!(
        retried.len(),
        2,
        "new queued work cannot alter the failed transaction"
    );
    assert!(Arc::ptr_eq(&retried[0].prepared, &prepared_second));
    assert!(Arc::ptr_eq(&retried[1].prepared, &prepared_third));

    let originals: Vec<_> = [&prepared_second, &prepared_third]
        .into_iter()
        .flat_map(|prepared| prepared.history_events.iter())
        .map(|event| {
            let event_id = event.event_id.clone();
            let payload_json = event.payload_json.clone();
            (event_id, payload_json)
        })
        .collect();
    db.execute_unprepared("DROP TRIGGER reject_third_effect")
        .await?;
    drop(gate);
    fixture
        .store
        .thread_persistence()
        .retry_history(id, generation)
        .await?;
    while status.borrow_and_update().error.is_some() {
        status.changed().await?;
    }
    assert_eq!(lock_progress(&fixture.sink.0).durable, 3);

    for (event_id, payload_json) in originals {
        let event = reader
            .read_event(
                event_id,
                HistoryDemand {
                    max_rows: 1,
                    max_bytes: 64 * 1024,
                },
            )
            .await?;
        assert_eq!(
            event.payload_json, payload_json,
            "retry must commit the accepted immutable payload"
        );
    }
    fixture.handoff(&fourth).await?;
    fixture.finish(4).await?;
    db.close().await?;
    Ok(())
}

#[tokio::test]
async fn cold_current_upgrades_assistant_pairing_before_the_next_loopback_request() -> Result<()> {
    use any_agent::{
        context::{ContextContent, ContextRecord, ContextSnapshot, ContextSource, OpaquePayload},
        model::{ModelFactory, ModelRequest, ModelToolDeclaration, ToolCallMode},
        thread::current::{RuntimeEpoch, ThreadCurrent},
    };
    use pl_model::{
        model::{ModelDefinition, ModelTransportProfile},
        runtime::ThreadModel,
    };
    use pl_provider_fixture::{
        FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_text,
        responses_tool_calls,
    };
    use serde_json::{Value, json};

    let provider = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "First request",
            0,
            Reply::Sse(responses_tool_calls(
                "original-response",
                "model",
                &[RealtimeToolCall {
                    item_id: "fc_fixture",
                    call_id: "call_legacy",
                    name: "lookup",
                    arguments: r#"{"q":1}"#.into(),
                }],
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "Continue v5",
            1,
            Reply::Sse(responses_text("done v5", "next-5", "model")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "Continue v6",
            2,
            Reply::Sse(responses_text("done v6", "next-6", "model")),
        ),
    ])
    .await?;
    let mut model = ModelDefinition::compatible("model");
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let runtime = pl_model::runtime::new_with_account_id(
        "migration-fixture",
        pl_model_openai::endpoint::endpoint(Some(provider.base_url())),
        model,
    )?;
    let model = ModelFactory::new(ThreadModel::new(runtime, None));
    let tools = Arc::from([ModelToolDeclaration {
        tool_id: "lookup".into(),
        definition: pl_agent_tool::ToolDefinition::json(
            "lookup",
            "Look up a fixture",
            json!({"type":"object","properties":{"q":{"type":"integer"}},"required":["q"]}),
        )?,
        allow_programmatic: false,
        presentation_contract: None,
    }]);
    let user = |id: &str, turn: &str, text: &str| ContextRecord {
        id: id.into(),
        turn_id: Some(turn.into()),
        source: ContextSource::User,
        content: vec![ContextContent::Text { text: text.into() }],
        tool_calls: Vec::new(),
        tool_data: Default::default(),
    };
    let request = |attempt: &str, turn: &str, context: ContextSnapshot| ModelRequest {
        thread_id: "migration-fixture".into(),
        turn_id: turn.into(),
        attempt_id: attempt.into(),
        context,
        tools: Arc::clone(&tools),
        tool_call_mode: ToolCallMode::Sequential,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation: Default::default(),
        members: None,
        progress: None,
    };
    let mut session = model.open_session().await?;
    let source = session
        .prepare(request(
            "source",
            "original-turn",
            ContextSnapshot {
                revision: 1,
                records: Arc::from([user("original-input", "original-turn", "First request")]),
            },
        ))
        .await?
        .execute()
        .await?;
    assert_eq!(source.tool_calls.len(), 1);
    let canonical = source.tool_calls[0].call_id.clone();
    assert_ne!(canonical, "call_legacy");
    session.close().await?;

    let directory = tempfile::tempdir()?;
    let store = StudioStore::open(directory.path().join("data/studio.sqlite")).await?;
    for version in [5, 6] {
        let thread = test_thread(&format!("assistant-source-v{version}"));
        super::storage_fault_tests::register_test_thread(&store, &thread).await?;
        let paths = store.session_paths("project-test", &thread.id)?;
        tokio::fs::create_dir_all(paths.root()).await?;
        let mut calls = source.tool_calls.clone();
        let mut content = source.content.clone();
        for item in &mut content {
            if let ContextContent::Opaque { payload } = item {
                let mut frame: Value = serde_json::from_str(payload.content())?;
                frame["settlementRelayed"] = json!(true);
                if version == 5 {
                    frame.as_object_mut().unwrap().remove("sourceAttemptId");
                    frame.as_object_mut().unwrap().remove("callBindings");
                    frame["bindings"][0]["callId"] = json!("call_legacy");
                    calls[0].call_id = "call_legacy".into();
                }
                *payload = OpaquePayload::new(payload.format(), version, frame.to_string())?;
            }
        }
        let mut saved = ThreadCurrent::new(thread.id.clone(), RuntimeEpoch::new());
        saved.state.context = ContextSnapshot {
            revision: 3,
            records: Arc::from([
                user("original-input", "original-turn", "First request"),
                ContextRecord {
                    id: "source:output".into(),
                    turn_id: Some("original-turn".into()),
                    source: ContextSource::Assistant,
                    content,
                    tool_calls: calls.clone(),
                    tool_data: Default::default(),
                },
                ContextRecord {
                    id: "original-result".into(),
                    turn_id: Some("original-turn".into()),
                    source: ContextSource::ToolResult {
                        call_id: calls[0].call_id.clone(),
                        tool_id: "lookup".into(),
                    },
                    content: vec![ContextContent::Text {
                        text: "original tool result".into(),
                    }],
                    tool_calls: Vec::new(),
                    tool_data: Default::default(),
                },
            ]),
        };
        saved.state.usage_summary.totals.inference_count = 4;
        saved
            .state
            .usage_summary
            .pricing
            .add_costs(&crate::test_support::estimated_usd("0.25"));
        let bytes = serde_json::to_vec(&saved)?;
        tokio::fs::write(paths.current_file(), &bytes).await?;
        let loaded =
            crate::studio::thread_factory::recovery::load_current_for_recovery(&store, &thread)
                .await?
                .context("saved current")?;
        assert!(!paths.history_database().try_exists()?);
        assert_eq!(tokio::fs::read(paths.current_file()).await?, bytes);
        assert_eq!(loaded.state.usage_summary.totals.inference_count, 4);
        assert_eq!(
            loaded.state.usage_summary.pricing.standard.estimated_costs[0]
                .amount
                .to_string(),
            "0.25"
        );
        let mut records = loaded.state.context.records.to_vec();
        assert_eq!(records[1].tool_calls[0].call_id, canonical);
        assert!(
            matches!(&records[2].source, ContextSource::ToolResult { call_id, .. } if call_id == &canonical)
        );
        records.push(user(
            "next-input",
            "next-turn",
            &format!("Continue v{version}"),
        ));
        let mut session = model.open_session().await?;
        session
            .prepare(request(
                "next",
                "next-turn",
                ContextSnapshot {
                    revision: 4,
                    records: records.into(),
                },
            ))
            .await?
            .execute()
            .await?;
        session.close().await?;

        let before = provider.recorded().len();
        Arc::make_mut(&mut saved.state.context.records)[1].id = "missing-provenance".into();
        let unknown = serde_json::to_vec(&saved)?;
        tokio::fs::write(paths.current_file(), &unknown).await?;
        assert!(
            crate::studio::thread_factory::recovery::load_current_for_recovery(&store, &thread)
                .await
                .is_err()
        );
        assert_eq!(tokio::fs::read(paths.current_file()).await?, unknown);
        let records = Arc::make_mut(&mut saved.state.context.records);
        records[1].id = "source:output".into();
        records[1].tool_calls[0].arguments =
            OpaquePayload::new("application/json", 1, r#"{"q":2}"#)?;
        let conflict = serde_json::to_vec(&saved)?;
        tokio::fs::write(paths.current_file(), &conflict).await?;
        assert!(
            crate::studio::thread_factory::recovery::load_current_for_recovery(&store, &thread)
                .await
                .is_err()
        );
        assert_eq!(tokio::fs::read(paths.current_file()).await?, conflict);
        assert_eq!(provider.recorded().len(), before);
    }
    let sent = provider.finish().await?;
    assert_eq!(sent.len(), 3);
    for request in &sent[1..] {
        let input = request.body["input"]
            .as_array()
            .context("Responses input")?;
        assert!(
            input
                .iter()
                .any(|item| item["type"] == "function_call" && item["call_id"] == "call_legacy")
        );
        assert!(
            input
                .iter()
                .any(|item| item["type"] == "function_call_output"
                    && item["call_id"] == "call_legacy"
                    && item["output"]
                        == serde_json::json!([
                            {"type":"input_text", "text":"original tool result"}
                        ]))
        );
    }
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn manual_compaction_records_a_call_without_a_turn() -> Result<()> {
    use any_agent::{
        context::{ContextContent, ContextRecord, ContextSource},
        model::ModelFactory,
        thread::{
            AgentHost, ContextReplacementReason, ReplaceContext,
            context_preparation::{
                ContextPreparation, ContextPreparationHook, ContextPreparationRequest,
                ContextPreparer,
            },
            history_sink::HistorySinkHandle,
        },
    };
    use pl_model::{
        model::{ModelDefinition, ModelTransportProfile},
        runtime::{ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel},
    };
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};

    const INSTRUCTIONS: &str = "Compress the conversation";
    const REQUIREMENT: &str = "Summarize the committed history";
    #[derive(Debug)]
    struct ManualCompactor(ThreadModel);
    impl ContextPreparationHook for ManualCompactor {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            let (attempt, members) = request.enter_model_compacting().await.unwrap();
            let mut model = request.model;
            model.attempt_id = attempt;
            model.members = Some(members);
            let result = self
                .0
                .compact(
                    model,
                    ThreadCompactionOptions {
                        strategy: ThreadCompactionStrategy::TextSummary,
                        instructions: INSTRUCTIONS.into(),
                        requirement: REQUIREMENT.into(),
                        summary_prefix: "Summary".into(),
                        max_output_tokens: Some(64),
                    },
                )
                .await;
            match result {
                Ok(result) => ContextPreparation::Prepared {
                    excluded_tool_ids: Vec::new(),
                    inputs: Default::default(),
                    instruction_binding: None,
                    rejected_mutations: Vec::new(),
                    replacement: Some(result.replacement),
                    facts: request.current_facts.to_vec(),
                    mutations: Vec::new(),
                },
                Err(error) => ContextPreparation::Failed {
                    error,
                    mutations: Vec::new(),
                },
            }
        }
    }

    let mut events = responses_text("Compressed history", "manual-result", "manual-model");
    events.last_mut().unwrap()["response"]["usage"] = serde_json::json!({
        "input_tokens": 11, "output_tokens": 7, "total_tokens": 18,
        "input_tokens_details": {"cached_tokens": 0},
    });
    let provider = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        format!("{INSTRUCTIONS}\n\n{REQUIREMENT}"),
        0,
        Reply::Sse(events),
    )])
    .await?;
    let mut model = ModelDefinition::compatible("manual-model");
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let runtime = pl_model::runtime::new_with_account_id(
        "manual",
        pl_model_openai::endpoint::endpoint(Some(provider.base_url())),
        model,
    )?
    .with_billing_context(crate::test_support::loopback_billing_context(
        "manual",
        "manual-model",
    )?);
    let model = ThreadModel::new(runtime, None);
    let id = "manual-compaction-without-turn";
    let fixture = Fixture::new(id).await?;
    let session = ModelFactory::new(model.clone()).open_session().await?;
    let owner = AgentHost::start_current(id.into(), Some(session))?;
    let calls = fixture.store.calls();
    let run_id = "manual-compaction-run";
    owner.install_api_call_sink(Arc::new(calls.native_call_sink(
        id,
        id,
        Some(run_id.into()),
    )));
    owner
        .attach_history(HistorySinkHandle::new(fixture.sink.clone()))
        .await?;
    owner
        .set_context_preparation(Some(ContextPreparer::new(ManualCompactor(model))))
        .await?;
    let base = owner
        .replace_context(ReplaceContext {
            expected_revision: 0,
            reason: ContextReplacementReason::Rebuild,
            records: vec![ContextRecord {
                id: "history".into(),
                turn_id: None,
                source: ContextSource::Runtime {
                    source_id: "seed".into(),
                },
                content: vec![ContextContent::Text {
                    text: "Committed history for manual compaction".into(),
                }],
                tool_calls: Vec::new(),
                tool_data: Default::default(),
            }],
        })
        .await?;
    let projector =
        super::storage_fault_tests::spawn_live_projection_for_thread(fixture.store.clone(), id);
    let compacted = tokio::time::timeout(
        Duration::from_secs(10),
        owner.compact_context(base.revision, Default::default()),
    )
    .await?
    .with_context(|| format!("manual compaction fixture: {:?}", provider.recorded()))?;
    assert!(compacted.revision > base.revision);
    assert!(owner.snapshot().turns.is_empty());
    assert_eq!(provider.finish().await?.len(), 1);
    owner.close().await?;
    fixture.finish(owner.snapshot().commit_sequence).await?;
    projector.await?;
    calls.stop_best_effort();
    calls.join_stopped_writer().await?;
    let ledger = calls
        .read_page(id, run_id, None, &mut Default::default())
        .await?;
    assert_eq!(ledger.len(), 1);
    let receipt = &ledger[0];
    assert_eq!(receipt.turn_id, None);
    assert_eq!(receipt.billing.purpose.as_deref(), Some("compaction"));
    assert_eq!(calls.thread_usage(id).await?.totals.total_tokens, 18);
    fixture.store.close().await?;
    Ok(())
}

#[tokio::test]
async fn stopped_writer_joins_workers_and_history_reopens_with_a_new_owner() -> Result<()> {
    let id = "retirement-writer-join";
    let mut fixture = Fixture::new(id).await?;
    let channel = fixture.sink.0.channel.clone();
    let write = ticket(id, 1);
    fixture.handoff(&write).await?;
    channel.await_handoff_durable(id, 1).await?;

    let (release, released) = tokio::sync::oneshot::channel();
    channel.workers.lock().await.push(tokio::spawn(async move {
        let _ = released.await;
    }));
    let waiter_channel = channel.clone();
    let waiter = tokio::spawn(async move { waiter_channel.stop_and_join().await });
    channel.stopping.cancelled().await;
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    assert!(
        !channel.workers.lock().await.is_empty(),
        "cancelled waits cannot lose join ownership"
    );
    release
        .send(())
        .map_err(|_| anyhow::anyhow!("controlled worker lost its owner"))?;
    tokio::time::timeout(Duration::from_secs(5), channel.stop_and_join()).await??;
    assert!(channel.workers.lock().await.is_empty());
    assert!(
        fixture.sink.admit(id, ticket(id, 2)).is_err(),
        "old sinks cannot resume writing"
    );

    let store = fixture.store.clone();
    let reopened = ThreadStorageSink::new(store.clone(), test_thread(id)).await?;
    assert!(!Arc::ptr_eq(&channel, &reopened.0.channel));
    let mut projection = live_projection(&reopened).await?;
    let next = ticket(id, 1);
    reopened.admit(id, next.clone())?;
    let prepared = projection.prepare_committed(
        (&reopened.0.desktop().thread).into(),
        &next.effect,
        &next.state,
    )?;
    reopened.0.channel.prepare(prepared);
    reopened.0.channel.await_handoff_durable(id, 1).await?;
    let page = store
        .history(id)
        .await?
        .reader()
        .events_page(
            HistoryEventsQuery::AllEvents,
            None,
            None,
            HistoryDemand {
                max_rows: 64,
                max_bytes: 1024 * 1024,
            },
        )
        .await?;
    assert!(page.entries.len() >= 2);
    reopened.0.channel.stop_and_join().await?;
    Ok(())
}

#[tokio::test]
async fn worker_join_failure_remains_a_failure_after_retry() -> Result<()> {
    let fixture = Fixture::new("retirement-worker-failure").await?;
    let channel = fixture.sink.0.channel.clone();
    channel.workers.lock().await.push(tokio::spawn(async {
        panic!("controlled storage worker failure");
    }));
    assert!(channel.stop_and_join().await.is_err());
    assert!(channel.workers.lock().await.is_empty());
    assert!(
        channel.stop_and_join().await.is_err(),
        "retry cannot erase an observed worker failure"
    );
    Ok(())
}

#[tokio::test]
async fn history_writer_persists_a_projected_input_without_a_desktop_catalog() -> Result<()> {
    use crate::agent_host::{
        current_file::CurrentFile,
        current_writer::{CurrentSource, CurrentWriter},
    };
    use crate::history::{HistoryLimits, HistoryStore};
    use crate::thread_assembler::ClosePurpose;
    use any_agent::thread::{AgentHost, history_sink::HistorySinkHandle};

    let directory = tempfile::tempdir()?;
    let id = "standalone-history";
    let path = directory.path().join("history.sqlite");
    let history = HistoryStore::open(&path, id, HistoryLimits::default()).await?;
    let channel = Arc::new(HistoryChannel::new(Arc::new(AtomicU64::new(0))));
    let thread = AgentHost::start_current(id.to_owned(), None)?;
    let sink = ThreadStorageSink::start(
        history.clone(),
        channel.clone(),
        None,
        Some(IsolatedHistory {
            resources: pl_studio_storage::resource_store::FileResourceStore::new(
                directory.path().join("resources"),
            ),
            epoch: thread.runtime_epoch(),
            files: None,
            completion: None,
            retain_inbox_originals: false,
        }),
    )
    .await?;
    thread.attach_history(HistorySinkHandle::new(sink)).await?;
    let file = CurrentFile::new(directory.path().to_owned(), id.to_owned());
    let current = CurrentWriter::with_saved_hook(file.clone(), || {}, |_| {});
    let epoch = thread.runtime_epoch();
    current
        .activate(None, epoch, CurrentSource::from_thread(thread.clone()))
        .await?;
    let export = visible_input_ticket(id, 1, "standalone-input")?;
    let accepted = thread
        .submit_input(export.state.inputs[0].input.clone(), None)
        .await?;
    tokio::time::timeout(
        Duration::from_secs(5),
        channel.await_admitted_durable(id, accepted.accepted_sequence),
    )
    .await??;
    current.close(epoch, ClosePurpose::Preserve).await?;
    let checkpoint = file
        .load()
        .await?
        .context("isolated Current missing after close")?;
    assert!(
        checkpoint
            .state
            .inputs
            .iter()
            .any(|input| input.input.id == "standalone-input")
    );
    tokio::time::timeout(
        Duration::from_secs(5),
        channel.await_admitted_durable(id, thread.snapshot().commit_sequence),
    )
    .await??;
    channel.stop_and_join().await?;
    history.close().await?;

    let restored = AgentHost::restore_current(checkpoint, None)?;
    assert!(
        restored
            .snapshot()
            .inputs
            .iter()
            .any(|input| input.input.id == "standalone-input")
    );
    let history = HistoryStore::open(&path, id, HistoryLimits::default()).await?;
    let channel = Arc::new(HistoryChannel::new(Arc::new(AtomicU64::new(0))));
    let sink = ThreadStorageSink::start(
        history.clone(),
        channel.clone(),
        None,
        Some(IsolatedHistory {
            resources: pl_studio_storage::resource_store::FileResourceStore::new(
                directory.path().join("resources"),
            ),
            epoch: restored.runtime_epoch(),
            files: None,
            completion: None,
            retain_inbox_originals: false,
        }),
    )
    .await?;
    restored
        .attach_history(HistorySinkHandle::new(sink))
        .await?;
    let export = visible_input_ticket(id, 1, "after-cold-restore")?;
    let accepted = restored
        .submit_input(export.state.inputs[0].input.clone(), None)
        .await?;
    tokio::time::timeout(
        Duration::from_secs(5),
        channel.await_admitted_durable(id, accepted.accepted_sequence),
    )
    .await??;
    restored.close().await?;
    tokio::time::timeout(
        Duration::from_secs(5),
        channel.await_admitted_durable(id, restored.snapshot().commit_sequence),
    )
    .await??;
    channel.stop_and_join().await?;
    history.close().await?;

    let reader = HistoryStore::open_reader(&path, id, HistoryLimits::default()).await?;
    let page = reader
        .events_page(
            HistoryEventsQuery::AllEvents,
            None,
            None,
            HistoryDemand {
                max_rows: 32,
                max_bytes: 64 * 1024,
            },
        )
        .await?;
    assert!(
        page.entries
            .iter()
            .any(|event| event.entity_id.as_deref() == Some("standalone-input")),
        "reopened history lost the accepted input"
    );
    assert!(
        page.entries
            .iter()
            .any(|event| event.entity_id.as_deref() == Some("after-cold-restore")),
        "cold-restored owner did not persist the next input"
    );
    reader.close().await;
    assert!(!directory.path().join("studio.sqlite").exists());
    Ok(())
}

#[tokio::test]
async fn external_inbox_original_survives_ack_and_cold_window_release() -> Result<()> {
    use any_agent::{
        context::{AgentMessageKind, ContextContent, OpaquePayload, ResourceReference},
        control::task_control::utf8_page,
        thread::{AgentHost, ThreadError, inbox::ThreadMessage},
    };
    use tokio::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;

    let directory = tempfile::tempdir()?;
    let thread = "external-inbox-original";
    let history = HistoryStore::open(
        &directory.path().join("history.sqlite"),
        thread,
        HistoryLimits::default(),
    )
    .await?;
    let owner = AgentHost::start_external(thread.into())?;
    let channel = ThreadStorageSink::attach_external(
        history.clone(),
        pl_studio_storage::resource_store::FileResourceStore::new(
            directory.path().join("resources"),
        ),
        &owner,
    )
    .await?;
    let report = ThreadMessage {
        id: "child-report".into(),
        source_id: "child-agent".into(),
        kind: AgentMessageKind::Report,
        payload: OpaquePayload::new("pl.studio.turn-report", 1, "子任务完成".repeat(8_000))?,
        context: vec![
            ContextContent::Text {
                text: "开始".into(),
            },
            ContextContent::Text {
                text: "正文".repeat(400).into(),
            },
            ContextContent::Resource {
                reference: ResourceReference::new(
                    "archive-original".into(),
                    3,
                    "text/plain".into(),
                )?,
            },
            ContextContent::Text {
                text: "末尾".into(),
            },
        ],
    };
    let small = ThreadMessage {
        id: "later-report".into(),
        payload: OpaquePayload::text("后续事件".repeat(160)),
        ..report.clone()
    };
    owner.send_message(report.clone()).await?;
    owner.send_message(small.clone()).await?;

    let deadline = || Instant::now() + Duration::from_secs(5);
    let first = owner
        .observe_next_event(None, deadline(), CancellationToken::new())
        .await?;
    assert_eq!(first.events.len(), 2);
    let big = &first.events[0];
    assert_eq!(big["truncated"], true);
    assert_eq!(big["contentBlocks"], 4);
    assert!(!big["content"].to_string().contains("archive-original"));
    let message_ref = big["messageRef"]
        .as_str()
        .context("truncated message reference")?;
    let inline = &first.events[1];
    assert!(inline.get("truncated").is_none());
    assert_eq!(inline["payload"], serde_json::to_value(&small.payload)?);
    assert_eq!(inline["content"], serde_json::to_value(&small.context)?);
    let repeated = owner
        .observe_next_event(None, deadline(), CancellationToken::new())
        .await?;
    assert_eq!(repeated.events, first.events);
    assert_eq!(repeated.cursor, first.cursor);
    let ack = owner
        .observe_next_event(
            Some(first.cursor.clone()),
            Instant::now() + Duration::from_millis(50),
            CancellationToken::new(),
        )
        .await?;
    assert!(ack.timed_out);
    assert_eq!(ack.cursor, first.cursor);

    let through = owner.snapshot().commit_sequence;
    channel.await_admitted_durable(thread, through).await?;
    owner.release_history_through(through)?;
    assert!(
        !owner
            .snapshot()
            .inbox
            .iter()
            .any(|record| record.message.id == report.id)
    );
    let original = owner
        .read_external_event(message_ref, CancellationToken::new())
        .await?;
    let expected = serde_json::to_string(&report)?;
    let wire = serde_json::to_string(&original)?;
    let mut cursor = 0;
    let mut reconstructed = String::new();
    loop {
        let page = utf8_page(message_ref, &wire, cursor, 997)?;
        reconstructed.push_str(page["content"].as_str().context("UTF-8 content")?);
        let Some(next) = page["nextCursor"].as_u64() else {
            break;
        };
        let next = usize::try_from(next)?;
        assert!(next > cursor);
        cursor = next;
    }
    assert_eq!(reconstructed.as_bytes(), expected.as_bytes());
    let other = AgentHost::start_external(thread.into())?;
    assert!(matches!(
        other
            .read_external_event(message_ref, CancellationToken::new())
            .await,
        Err(ThreadError::InvalidEventReference)
    ));
    other.close().await?;
    owner.close().await?;
    channel.stop_and_join_for_deletion().await?;
    history.close().await?;
    Ok(())
}

#[tokio::test]
async fn acp_delete_interrupts_an_admitted_history_drain_and_joins_the_writer() -> Result<()> {
    let id = "acp-history-upgrade";
    let fixture = Fixture::new(id).await?;
    let channel = fixture.sink.0.channel.clone();
    // Admit a real original fact but do not hand it to the desktop projector.
    // It stays queued in the writer until deletion; no timer or I/O delay supplies the gap.
    fixture.sink.admit(id, ticket(id, 1))?;
    let delete = tokio_util::sync::CancellationToken::new();
    let close = channel.close_isolated(id, &delete);
    tokio::pin!(close);
    assert!(futures::poll!(&mut close).is_pending());
    assert_eq!(lock_progress(&fixture.sink.0).flush_target, 1);
    assert_eq!(channel.subscribe().borrow().committed_sequence, 0);

    let (release, released) = tokio::sync::oneshot::channel();
    channel.workers.lock().await.push(tokio::spawn(async move {
        let _ = released.await;
    }));
    delete.cancel();
    tokio::select! {
        result = &mut close => anyhow::bail!("Delete did not join every writer task: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(3), channel.stopping.cancelled()) => result?,
    }
    assert!(!channel.deletion_joined());
    release
        .send(())
        .expect("the original worker must still be joined");
    tokio::time::timeout(Duration::from_secs(5), close).await??;
    assert!(channel.deletion_joined());
    assert_eq!(channel.subscribe().borrow().committed_sequence, 0);
    assert!(channel.workers.lock().await.is_empty());
    fixture.store.close().await?;
    Ok(())
}
