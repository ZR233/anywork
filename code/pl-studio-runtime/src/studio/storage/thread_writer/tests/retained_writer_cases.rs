// Original cases from tests/writer.rs that use owner-private queue/worker injection.
// Rebase into Storage or split the private synchronization probe from the Runtime fixture.
use super::storage_fault_tests::{
    Fixture, live_projection, ready, test_thread, ticket, visible_input_ticket,
};
use super::*;
use crate::history::{HistoryDemand, HistoryEventsQuery, HistoryLimits};
use any_agent::thread::{ToolDeliveryTarget, history_sink::HistorySink};
use pl_studio_protocol::run_capture::RunLedgerSource;
use sea_orm::{ConnectionTrait, Database};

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
        pl_studio_storage::thread_writer::tool_task::read(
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
        pl_studio_storage::thread_writer::tool_task::read(&reader, &fixture.sink.0.resources, &task.id)
            .await?
            .context("completed task must be read from its original History fact")?;
    assert_eq!(saved.task, task);
    assert_eq!(
        pl_studio_storage::thread_writer::tool_task::read(&reader, &fixture.sink.0.resources, &task.call_id)
            .await?
            .unwrap()
            .task,
        task
    );
    assert_delivery(&saved.delivery.context("complete original tool delivery")?)?;
    assert!(
        pl_studio_storage::thread_writer::tool_task::read(&reader, &fixture.sink.0.resources, "task:unknown")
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
    assert!(!channel.deletion_joined_for_test());
    release
        .send(())
        .expect("the original worker must still be joined");
    tokio::time::timeout(Duration::from_secs(5), close).await??;
    assert!(channel.deletion_joined_for_test());
    assert_eq!(channel.subscribe().borrow().committed_sequence, 0);
    assert!(channel.workers.lock().await.is_empty());
    fixture.store.close().await?;
    Ok(())
}
