use super::*;
use crate::{Evidence, ObservationUnit};
use std::sync::Arc;
use tracing::{Subscriber, field::Visit, span};

#[derive(Clone, Default)]
struct CapturedCallLog(Arc<Mutex<Vec<String>>>);

impl Visit for CapturedCallLog {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0
            .lock()
            .unwrap()
            .push(format!("{}={value}", field.name()));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0
            .lock()
            .unwrap()
            .push(format!("{}={value:?}", field.name()));
    }
}

impl Subscriber for CapturedCallLog {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, attributes: &span::Attributes<'_>) -> span::Id {
        attributes.record(&mut self.clone());
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        span::Id::from_u64(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    fn record(&self, _: &span::Id, values: &span::Record<'_>) {
        values.record(&mut self.clone());
    }

    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut self.clone());
    }

    fn enter(&self, _: &span::Id) {}

    fn exit(&self, _: &span::Id) {}
}

#[tokio::test]
async fn permanent_delete_calls_removes_all_body_revisions_and_preserves_neighbor_after_restart()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let store = CallsStore::prepare(&path).await?;
    store.record_effect(&attempt_effect("deleted", "first", 1));
    store.record_effect(&attempt_effect("neighbor", "retained", 1));
    apply_batch(&store.writer, &drain_batch(&store.writer).into()).await?;
    store.writer.log.lock().await.close();
    // The same identity has a historical body that is no longer in the locator index.
    store.record_effect(&attempt_effect("deleted", "first", 2));
    apply_batch(&store.writer, &drain_batch(&store.writer).into()).await?;
    {
        let mut log = store.writer.log.lock().await;
        let now = crate::unix_seconds();
        let (line, _) = event::encode_record(&CallLogRecord {
            version: event::CALL_LOG_RECORD_VERSION,
            kind: "attempt".into(),
            thread_id: "unindexed-child".into(),
            root_thread_id: Some("deleted".into()),
            call_id: "orphan-child-body".into(),
            recorded_at: now,
            ..Default::default()
        })?;
        // A complete orphan append must also be deleted by its root identity.
        log.append(event::record_day(now), now, &line).await?;
        log.sync_pending().await?;
        log.close();
    }
    store.record_effect(&attempt_effect("neighbor", "retained", 2));
    apply_batch(&store.writer, &drain_batch(&store.writer).into()).await?;
    let before = indexed_bodies(&store).await?;
    assert!(before.iter().any(|record| record.thread_id == "neighbor"));
    advance_processed(&store.writer, store.admitted_ticket());
    tokio::time::timeout(
        Duration::from_secs(5),
        store.delete_threads(&["deleted".into()]),
    )
    .await??;
    let retained = indexed_bodies(&store).await?;
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].thread_id, "neighbor");
    assert_eq!(retained[0].revision, 2);
    // A late producer uses the original writer; its stale fact must not recreate a body.
    store.record_effect(&attempt_effect("deleted", "late", 3));
    store.record_effect(&attempt_effect("neighbor", "new", 3));
    apply_batch(&store.writer, &drain_batch(&store.writer).into()).await?;
    store.close().await?;
    let reopened = CallsStore::open(&path).await?;
    let rows = reopened
        .writer
        .db
        .query_all_raw(statement(
            "SELECT thread_id,call_id FROM call_log_index",
            vec![],
        ))
        .await?;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.try_get::<String>("", "thread_id").unwrap() == "neighbor")
    );
    assert_eq!(indexed_bodies(&reopened).await?.len(), 2);
    let mut logs = tokio::fs::read_dir(temp.path().join("logs")).await?;
    while let Some(entry) = logs.next_entry().await? {
        let text = tokio::fs::read_to_string(entry.path()).await?;
        assert!(!text.contains("\"threadId\":\"deleted\""));
        assert!(!text.contains("\"callId\":\"late\""));
        assert!(!text.contains("orphan-child-body"));
    }
    reopened.close().await?;
    Ok(())
}

pub(super) async fn apply_batch(
    shared: &CallsWriter,
    pending: &VecDeque<QueuedCallMutation>,
) -> Result<(usize, Vec<String>, Option<BatchFailure>)> {
    let applied = apply_material_batch(shared, pending).await?;
    persist_diagnostics(shared, &applied.diagnostics, log::FileSync).await?;
    Ok((
        applied.completed,
        applied
            .failures
            .into_iter()
            .map(|(_, message, _)| message)
            .collect(),
        applied.deferred,
    ))
}

#[tokio::test]
async fn oversized_diagnostic_prose_does_not_consume_accounting_queue_budget() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let mut receipt = super::test_support::native_receipt("large-diagnostic", 42, 0.5)?;
    receipt.message = Some("diagnostic-only".repeat(150_000));
    let event = super::test_support::receipt_event(receipt)?;
    assert!(event.payload.byte_len() > 1024 * 1024);
    let sink = store.native_call_sink("root", "thread", Some(Arc::from("run")));
    let ticket = sink.try_admit_native(event)?;
    assert_eq!(ticket, 1);
    assert!(
        store.queue_progress().pending_bytes < 64 * 1024,
        "large diagnostic prose must not consume the accounting admission budget"
    );
    store.start().await;
    store
        .flush_write_target(&store.freeze_run_write_target("run"))
        .await?;
    let rows = store
        .read_capture_page("thread", "run", None, &mut Default::default())
        .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].billing.accounting.usage.output_tokens, Some(42));
    store.close().await
}

#[cfg(feature = "benchmarks")]
#[tokio::test]
async fn explicit_diagnostic_barrier_preserves_normal_bodies_over_one_mib_batch() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let display = "x".repeat(300 * 1024);
    let mut last_ticket = 0;
    // Four records fit the accounting batch but exceed the former diagnostic batch cap.
    for index in 0..4 {
        let CallMutation::Billing(record) = billing(&format!("thread-{index}"))? else {
            unreachable!("billing fixture creates a billing mutation")
        };
        let mut complete = record.record.clone();
        complete.account_display_name = Some(display.clone());
        last_ticket = store.admit_mutation(CallMutation::Billing(Box::new(
            PreparedRecord::new(complete)?,
        )))?;
    }
    store.start().await;
    let mut processed = store.subscribe_processed_ticket();
    tokio::time::timeout(Duration::from_secs(5), async {
        while *processed.borrow_and_update() < last_ticket {
            processed.changed().await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    tokio::time::timeout(
        Duration::from_secs(5),
        store.wait_diagnostics_through(last_ticket),
    )
    .await??;
    let bodies = indexed_bodies(&store).await?;
    assert_eq!(bodies.len(), 4);
    assert!(
        bodies
            .iter()
            .all(|body| body.account_display_name.as_deref() == Some(display.as_str()))
    );
    store.close().await
}

/// Exercise actual byte offsets and hashes, rather than only counting locator rows.
async fn indexed_bodies(store: &CallsStore) -> Result<Vec<CallLogRecord>> {
    let rows = store
        .writer
        .db
        .query_all_raw(statement("SELECT * FROM call_log_index", vec![]))
        .await?;
    let dir = store.writer.log.lock().await.root_dir().join("logs");
    let mut records = Vec::new();
    for row in rows {
        let segment: String = row.try_get("", "segment")?;
        let offset = usize::try_from(row.try_get::<i64>("", "offset")?)?;
        let length = usize::try_from(row.try_get::<i64>("", "length")?)?;
        let bytes = tokio::fs::read(dir.join(segment)).await?;
        let text = std::str::from_utf8(&bytes[offset..offset + length])?;
        let record = event::decode_record(text)?;
        assert_eq!(record.thread_id, row.try_get::<String>("", "thread_id")?);
        assert_eq!(record.call_id, row.try_get::<String>("", "call_id")?);
        assert_eq!(record.revision, row.try_get::<i64>("", "revision")?);
        assert_eq!(
            any_agent::context::content_hash(text.as_bytes()),
            row.try_get::<String>("", "content_hash")?
        );
        records.push(record);
    }
    Ok(records)
}

#[tokio::test]
async fn permanent_delete_calls_preserves_unrelated_segments_and_performance_samples() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let (_, failures, deferred) = apply_batch(
        &store.writer,
        &batch(vec![billing("deleted")?, billing("neighbor")?]),
    )
    .await?;
    assert!(failures.is_empty() && deferred.is_none());
    store.writer.log.lock().await.close();
    let (_, failures, deferred) =
        apply_batch(&store.writer, &batch(vec![billing("unrelated")?])).await?;
    assert!(failures.is_empty() && deferred.is_none());
    let row = store
        .writer
        .db
        .query_one_raw(statement(
            "SELECT segment FROM call_log_index WHERE thread_id='unrelated'",
            vec![],
        ))
        .await?
        .unwrap();
    let segment: String = row.try_get("", "segment")?;
    let path = temp.path().join("logs").join(segment);
    let before = tokio::fs::read(&path).await?;
    let modified = tokio::fs::metadata(&path).await?.modified()?;
    store
        .writer
        .db
        .execute_unprepared(
            "UPDATE api_call_ledger SET perf_output_tokens=1234 WHERE thread_id='neighbor';
         CREATE TRIGGER forbid_unrelated_delete BEFORE DELETE ON call_log_index
         WHEN OLD.thread_id='unrelated' BEGIN SELECT RAISE(ABORT,'unrelated locator deleted'); END;
         CREATE TRIGGER forbid_unrelated_insert BEFORE INSERT ON call_log_index
         WHEN NEW.thread_id='unrelated' BEGIN SELECT RAISE(ABORT,'unrelated locator replayed'); END;
         CREATE TRIGGER forbid_unrelated_update BEFORE UPDATE ON call_log_index
         WHEN OLD.thread_id='unrelated' BEGIN SELECT RAISE(ABORT,'unrelated locator updated'); END;
         CREATE TRIGGER forbid_sample_insert BEFORE UPDATE OF perf_source ON api_call_ledger
         BEGIN SELECT RAISE(ABORT,'performance replayed'); END;
         CREATE TRIGGER forbid_sample_update BEFORE UPDATE OF perf_output_tokens ON api_call_ledger
         BEGIN SELECT RAISE(ABORT,'performance updated'); END;",
        )
        .await?;
    store.delete_threads(&["deleted".into()]).await?;
    // The second deletion is an idempotent retry after all bodies have gone.
    store.delete_threads(&["deleted".into()]).await?;
    assert_eq!(tokio::fs::read(&path).await?, before);
    assert_eq!(tokio::fs::metadata(path).await?.modified()?, modified);
    let records = indexed_bodies(&store).await?;
    assert_eq!(records.len(), 2);
    assert!(records.iter().all(|record| record.thread_id != "deleted"));
    let samples = store.recent_performance_samples(100).await?;
    assert_eq!(samples.len(), 2);
    let row = store
        .writer
        .db
        .query_one_raw(statement(
            "SELECT output_tokens FROM call_performance_facts WHERE thread_id='neighbor'",
            vec![],
        ))
        .await?
        .unwrap();
    assert_eq!(row.try_get::<i64>("", "output_tokens")?, 1234);
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_uses_identity_without_decoding_unrelated_diagnostic_body() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let (_, failures, deferred) = apply_batch(
        &store.writer,
        &batch(vec![billing("deleted")?, billing("neighbor")?]),
    )
    .await?;
    assert!(failures.is_empty() && deferred.is_none());
    store.writer.log.lock().await.close();
    let row = store
        .writer
        .db
        .query_one_raw(statement(
            "SELECT segment FROM call_log_index WHERE thread_id='neighbor'",
            vec![],
        ))
        .await?
        .unwrap();
    let segment: String = row.try_get("", "segment")?;
    let path = temp.path().join("logs").join(&segment);
    let original = tokio::fs::read_to_string(&path).await?;
    let mut changed = String::new();
    let mut expected = String::new();
    for line in original.lines() {
        let mut value: serde_json::Value = serde_json::from_str(line)?;
        if value["threadId"] == "neighbor" {
            // Valid identity, deliberately incompatible disposable diagnostic and usage.
            value["diagnostic"] = serde_json::json!({"futureBody": true});
            value["usage"] = serde_json::json!("unreadable diagnostic projection");
            let line = serde_json::to_string(&value)?;
            assert!(event::decode_record(&line).is_err());
            expected.push_str(&line);
            expected.push('\n');
            changed.push_str(&line);
        } else {
            changed.push_str(line);
        }
        changed.push('\n');
    }
    tokio::fs::write(&path, changed).await?;
    store.delete_threads(&["deleted".into()]).await?;
    assert_eq!(tokio::fs::read_to_string(&path).await?, expected);
    let rows = store
        .writer
        .db
        .query_all_raw(statement(
            "SELECT thread_id,offset,length,content_hash FROM call_log_index WHERE segment=?",
            vec![segment.into()],
        ))
        .await?;
    assert!(!rows.is_empty());
    let bytes = expected.as_bytes();
    for row in rows {
        assert_eq!(row.try_get::<String>("", "thread_id")?, "neighbor");
        let offset = row.try_get::<i64>("", "offset")? as usize;
        let length = row.try_get::<i64>("", "length")? as usize;
        assert_eq!(
            row.try_get::<String>("", "content_hash")?,
            any_agent::context::content_hash(&bytes[offset..offset + length])
        );
    }
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_skips_unidentifiable_records_and_recovers_after_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let store = CallsStore::prepare(&path).await?;
    let (_, failures, deferred) = apply_batch(
        &store.writer,
        &batch(vec![billing("deleted")?, billing("neighbor")?]),
    )
    .await?;
    assert!(failures.is_empty() && deferred.is_none());
    store.writer.log.lock().await.close();
    let row = store
        .writer
        .db
        .query_one_raw(statement(
            "SELECT segment FROM call_log_index WHERE thread_id='neighbor'",
            vec![],
        ))
        .await?
        .unwrap();
    let segment: String = row.try_get("", "segment")?;
    let log_path = temp.path().join("logs").join(&segment);
    let original = tokio::fs::read(&log_path).await?;
    let mut expected = Vec::new();
    for line in original.split_inclusive(|byte| *byte == b'\n') {
        let text = std::str::from_utf8(&line[..line.len() - 1])?;
        let value: serde_json::Value = serde_json::from_str(text)?;
        if value["threadId"] != "deleted" {
            expected.extend_from_slice(line);
        }
    }

    let secret = b"synthetic-secret-must-not-be-logged";
    let malformed = [b"{\"diagnostic\":\"".as_slice(), secret, b"\",INVALID}\n"].concat();
    let empty_identity = b"{\"threadId\":\"\",\"callId\":\"unknown\",\"kind\":\"attempt\"}\n";
    let incomplete = [b"{\"threadId\":\"".as_slice(), secret].concat();
    let mut on_disk = original;
    on_disk.extend_from_slice(&malformed);
    on_disk.extend_from_slice(empty_identity);
    on_disk.extend_from_slice(&incomplete);
    expected.extend_from_slice(&malformed);
    expected.extend_from_slice(empty_identity);
    expected.extend_from_slice(&incomplete);
    tokio::fs::write(&log_path, on_disk).await?;

    // Keep a second, inactive dispatch alive while capturing. Otherwise
    // tracing-core 0.1.36 can cache Interest::never when another test first
    // registers this callsite without a subscriber (tokio-rs/tracing#3611).
    let _callsite_interest_guard = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
    let captured = CapturedCallLog::default();
    let dispatch = tracing::Dispatch::new(captured.clone());
    let _capture = tracing::dispatcher::set_default(&dispatch);
    store.delete_threads(&["deleted".into()]).await?;
    let records = captured.0.lock().unwrap().join("\n");
    for expected_field in [
        "reason=json_syntax",
        "decision=preserve_and_skip_index",
        "segment=",
        "line=",
        "offset=",
    ] {
        assert!(
            records.contains(expected_field),
            "missing {expected_field} in {records}"
        );
    }
    assert!(
        !records.contains(std::str::from_utf8(secret)?),
        "raw malformed record leaked into call-log diagnostics"
    );
    assert_eq!(tokio::fs::read(&log_path).await?, expected);
    let rows = store
        .writer
        .db
        .query_all_raw(statement(
            "SELECT thread_id,offset,length,content_hash FROM call_log_index WHERE segment=?",
            vec![segment.clone().into()],
        ))
        .await?;
    assert!(!rows.is_empty());
    for row in rows {
        assert_eq!(row.try_get::<String>("", "thread_id")?, "neighbor");
        let offset = row.try_get::<i64>("", "offset")? as usize;
        let length = row.try_get::<i64>("", "length")? as usize;
        assert_eq!(
            row.try_get::<String>("", "content_hash")?,
            any_agent::context::content_hash(&expected[offset..offset + length])
        );
    }
    store.close().await?;

    let reopened = CallsStore::open(&path).await?;
    reopened.delete_threads(&["deleted".into()]).await?;
    let remaining = indexed_bodies(&reopened).await?;
    assert!(!remaining.is_empty());
    assert!(
        remaining
            .iter()
            .all(|record| record.thread_id == "neighbor")
    );
    assert_eq!(tokio::fs::read(&log_path).await?, expected);
    reopened.close().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_preserves_incomplete_tail_across_index_failure_restart_and_append()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let store = CallsStore::prepare(&path).await?;
    let pending = batch(vec![billing("deleted")?, billing("neighbor")?]);
    let (_, failures, deferred) = apply_batch(&store.writer, &pending).await?;
    assert!(failures.is_empty() && deferred.is_none());
    store.writer.log.lock().await.close();

    let row = store
        .writer
        .db
        .query_one_raw(statement(
            "SELECT segment FROM call_log_index WHERE thread_id='neighbor'",
            vec![],
        ))
        .await?
        .unwrap();
    let segment: String = row.try_get("", "segment")?;
    let log_dir = temp.path().join("logs");
    let log_path = log_dir.join(&segment);
    let incomplete = b"{unknown-tail-with-secret-bytes";
    let mut bytes = tokio::fs::read(&log_path).await?;
    bytes.extend_from_slice(incomplete);
    tokio::fs::write(&log_path, bytes).await?;

    store
        .writer
        .db
        .execute_unprepared(
            "CREATE TABLE tail_repair_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE tail_repair_probe(parent INTEGER REFERENCES tail_repair_parent(id)
             DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_tail_locator_repair AFTER INSERT ON call_log_index
         WHEN NEW.thread_id='neighbor' BEGIN
             INSERT INTO tail_repair_probe VALUES(1);
         END;",
        )
        .await?;
    let error = store.delete_threads(&["deleted".into()]).await.unwrap_err();
    assert!(error.to_string().contains("FOREIGN KEY constraint failed"));
    assert!(tokio::fs::read(&log_path).await?.ends_with(incomplete));
    let mut entries = tokio::fs::read_dir(&log_dir).await?;
    let mut segments = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        segments.push(entry.path());
    }
    assert_eq!(
        segments.len(),
        2,
        "a durable later segment must seal the bad tail"
    );
    let barrier = segments
        .into_iter()
        .find(|candidate| candidate != &log_path)
        .expect("the segment barrier exists");
    assert_eq!(tokio::fs::metadata(barrier).await?.len(), 0);

    store
        .writer
        .db
        .execute_unprepared("DROP TRIGGER reject_tail_locator_repair")
        .await?;
    store.close().await?;

    let reopened = CallsStore::prepare(&path).await?;
    assert!(tokio::fs::read(&log_path).await?.ends_with(incomplete));
    let recovered = indexed_bodies(&reopened).await?;
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].thread_id, "neighbor");
    reopened.delete_threads(&["deleted".into()]).await?;

    reopened.record_effect(&attempt_effect("neighbor", "append-after-restart", 3));
    apply_batch(&reopened.writer, &drain_batch(&reopened.writer).into()).await?;
    assert!(tokio::fs::read(&log_path).await?.ends_with(incomplete));
    let recovered = indexed_bodies(&reopened).await?;
    assert!(
        recovered
            .iter()
            .all(|record| record.thread_id == "neighbor")
    );
    assert!(
        recovered
            .iter()
            .any(|record| record.call_id == "append-after-restart")
    );
    reopened.close().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_clears_database_when_log_directory_is_missing() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let (_, failures, deferred) = apply_batch(
        &store.writer,
        &batch(vec![billing("deleted")?, billing("neighbor")?]),
    )
    .await?;
    assert!(failures.is_empty() && deferred.is_none());
    store.writer.log.lock().await.close();
    let log_dir = temp.path().join("logs");
    tokio::fs::remove_dir_all(&log_dir).await?;

    // See the scoped-subscriber workaround in the malformed-record test above.
    let _callsite_interest_guard = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
    let captured = CapturedCallLog::default();
    let dispatch = tracing::Dispatch::new(captured.clone());
    let _capture = tracing::dispatcher::set_default(&dispatch);
    store.delete_threads(&["deleted".into()]).await?;
    let records = captured.0.lock().unwrap().join("\n");
    for expected in [
        "reason=log_directory_missing",
        "decision=treat_missing_directory_as_empty",
    ] {
        assert!(
            records.contains(expected),
            "missing {expected} in {records}"
        );
    }
    let rows = store
        .writer
        .db
        .query_all_raw(statement(
            "SELECT thread_id FROM call_log_index ORDER BY thread_id",
            vec![],
        ))
        .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].try_get::<String>("", "thread_id")?, "neighbor");
    assert!(!tokio::fs::try_exists(&log_dir).await?);
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_calls_failed_segment_repair_retries_before_next_write() -> Result<()> {
    permanent_delete_calls_failed_segment_repair(false).await
}

#[tokio::test]
async fn permanent_delete_calls_failed_segment_repair_recovers_after_restart() -> Result<()> {
    permanent_delete_calls_failed_segment_repair(true).await
}

async fn permanent_delete_calls_failed_segment_repair(restart: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let store = CallsStore::prepare(&path).await?;
    let pending = batch(vec![billing("deleted")?, billing("neighbor")?]);
    let (_, failures, deferred) = apply_batch(&store.writer, &pending).await?;
    assert!(failures.is_empty() && deferred.is_none());
    store
        .writer
        .db
        .execute_unprepared(
            "CREATE TABLE repair_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE repair_probe(parent INTEGER REFERENCES repair_parent(id)
             DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_locator_repair AFTER INSERT ON call_log_index
         WHEN NEW.thread_id='neighbor' BEGIN INSERT INTO repair_probe VALUES(1); END;",
        )
        .await?;
    let error = store.delete_threads(&["deleted".into()]).await.unwrap_err();
    assert!(error.to_string().contains("FOREIGN KEY constraint failed"));
    // Replacement completed, but no old offset is allowed to survive a failed commit.
    assert!(indexed_bodies(&store).await?.is_empty());
    let mut entries = tokio::fs::read_dir(temp.path().join("logs")).await?;
    while let Some(entry) = entries.next_entry().await? {
        assert!(
            !tokio::fs::read_to_string(entry.path())
                .await?
                .contains("\"threadId\":\"deleted\"")
        );
    }
    store
        .writer
        .db
        .execute_unprepared("DROP TRIGGER reject_locator_repair")
        .await?;
    let store = if restart {
        store.close().await?;
        CallsStore::prepare(&path).await?
    } else {
        store
    };
    // Deletion itself repairs an already-replaced segment without a later writer.
    if !restart {
        store.delete_threads(&["deleted".into()]).await?;
        let recovered = indexed_bodies(&store).await?;
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].thread_id, "neighbor");
    }
    // Repair precedes identity deduplication: retrying the same neighbor billing must
    // not append it again or replay its performance sample.
    store
        .writer
        .db
        .execute_unprepared(
            "CREATE TRIGGER forbid_sample_replay BEFORE UPDATE OF perf_source ON api_call_ledger
         BEGIN SELECT RAISE(ABORT,'performance replayed'); END;",
        )
        .await?;
    let CallMutation::Billing(neighbor) = &pending[1].mutation else {
        unreachable!()
    };
    let retry = batch(vec![CallMutation::Billing(Box::new(PreparedRecord::new(
        neighbor.record.clone(),
    )?))]);
    let (_, failures, deferred) = apply_batch(&store.writer, &retry).await?;
    assert!(failures.is_empty() && deferred.is_none(), "{failures:?}");
    assert_eq!(indexed_bodies(&store).await?.len(), 1);
    store.delete_threads(&["deleted".into()]).await?;
    assert_eq!(store.recent_performance_samples(100).await?.len(), 1);
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_calls_invalidation_failure_preserves_original_locators() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let (_, failures, deferred) = apply_batch(
        &store.writer,
        &batch(vec![billing("deleted")?, billing("neighbor")?]),
    )
    .await?;
    assert!(failures.is_empty() && deferred.is_none());
    store
        .writer
        .db
        .execute_unprepared(
            "CREATE TABLE invalidation_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE invalidation_probe(parent INTEGER REFERENCES invalidation_parent(id)
             DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_invalidation AFTER DELETE ON call_log_index
         BEGIN INSERT INTO invalidation_probe VALUES(1); END;",
        )
        .await?;
    let error = store.delete_threads(&["deleted".into()]).await.unwrap_err();
    assert!(error.to_string().contains("FOREIGN KEY constraint failed"));
    // The invalidation commit failed, so replacement must not have started.
    assert_eq!(indexed_bodies(&store).await?.len(), 2);
    store
        .writer
        .db
        .execute_unprepared("DROP TRIGGER reject_invalidation")
        .await?;
    store.delete_threads(&["deleted".into()]).await?;
    let records = indexed_bodies(&store).await?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].thread_id, "neighbor");
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_calls_cancellation_keeps_replacement_and_index_serialized() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let (_, failures, deferred) = apply_batch(
        &store.writer,
        &batch(vec![billing("deleted")?, billing("neighbor")?]),
    )
    .await?;
    assert!(failures.is_empty() && deferred.is_none());
    store
        .writer
        .db
        .execute_unprepared("CREATE TABLE deletion_blocker(value INTEGER)")
        .await?;
    let blocker = store.writer.db.begin().await?;
    blocker
        .execute_unprepared("INSERT INTO deletion_blocker VALUES(1)")
        .await?;
    let deleting = store.clone();
    let caller = tokio::spawn(async move { deleting.delete_threads(&["deleted".into()]).await });
    // The SQLite write lock holds the deletion inside its mutation task.
    tokio::time::timeout(Duration::from_secs(2), async {
        while store.writer.log.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    blocker.rollback().await?;
    // Queue behind the owned deletion task, rather than racing its blocking file write.
    drop(store.writer.log.lock().await);
    let records = indexed_bodies(&store).await?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].thread_id, "neighbor");
    assert_eq!(store.recent_performance_samples(100).await?.len(), 1);
    store.close().await?;
    Ok(())
}

pub(super) fn billing(thread: &str) -> Result<CallMutation> {
    Ok(CallMutation::Billing(Box::new(PreparedRecord::new(
        CallLogRecord {
            version: event::CALL_LOG_RECORD_VERSION,
            kind: "billing".into(),
            thread_id: thread.into(),
            root_thread_id: Some(thread.into()),
            call_id: format!("{thread}:call"),
            status: "committed".into(),
            recorded_at: crate::unix_seconds(),
            account_id: Some("account".into()),
            model_id: Some("model".into()),
            usage: Some(event::CallUsageRecord {
                output_tokens: Some(10),
                ..Default::default()
            }),
            usage_status: Some(any_agent::usage::UsageStatus::Partial),
            timing: Some(event::CallTimingRecord {
                first_output_source: crate::FirstOutputSource::Unobserved,
                response_millis: Some(100),
                ..Default::default()
            }),
            throughput_epoch: event::THROUGHPUT_EPOCH,
            ..Default::default()
        },
    )?)))
}

pub(super) fn batch(mutations: Vec<CallMutation>) -> VecDeque<QueuedCallMutation> {
    mutations
        .into_iter()
        .enumerate()
        .map(|(index, mutation)| QueuedCallMutation {
            ticket: index as u64 + 1,
            accepted_at: tokio::time::Instant::now(),
            accepted_at_millis: 0,
            bytes: mutation.estimated_bytes(),
            mutation,
        })
        .collect()
}

#[test]
fn prepared_billing_binds_one_analysis_to_jsonl_and_sql() -> Result<()> {
    use any_agent::usage::UsageStatus;

    let CallMutation::Billing(base) = billing("thread")? else {
        unreachable!()
    };
    let mut invalid_cache = base.record.clone();
    invalid_cache.usage.as_mut().unwrap().input_tokens = Some(1);
    invalid_cache.usage.as_mut().unwrap().cache_read_tokens = Some(2);
    let mut invalid_total = base.record.clone();
    invalid_total.usage.as_mut().unwrap().input_tokens = Some(1);
    invalid_total.usage.as_mut().unwrap().total_tokens = Some(99);
    let mut unknown = base.record.clone();
    unknown.usage = Some(event::CallUsageRecord::default());
    let mut zero = base.record.clone();
    zero.usage.as_mut().unwrap().output_tokens = Some(0);
    let mut reported_zero = zero.clone();
    reported_zero.usage.as_mut().unwrap().input_tokens = Some(0);
    reported_zero.usage.as_mut().unwrap().cache_read_tokens = Some(0);
    reported_zero.usage.as_mut().unwrap().total_tokens = Some(0);
    let mut forged_invalid = base.record.clone();
    forged_invalid.usage_status = Some(UsageStatus::Invalid);
    let mut rejected = base.record.clone();
    rejected.status = CallStatus::Rejected.as_str().into();
    let mut inconsistent_timing = base.record.clone();
    inconsistent_timing.timing.as_mut().unwrap().ttft_millis = Some(1);
    let mut missing_timing = base.record.clone();
    missing_timing.timing = None;
    for (record, status, valid) in [
        (base.record.clone(), UsageStatus::Partial, true),
        (forged_invalid, UsageStatus::Partial, true),
        (invalid_cache, UsageStatus::Invalid, false),
        (invalid_total, UsageStatus::Invalid, false),
        (unknown, UsageStatus::Missing, false),
        (zero, UsageStatus::Partial, false),
        (reported_zero, UsageStatus::Reported, false),
        (rejected, UsageStatus::Partial, false),
        (inconsistent_timing, UsageStatus::Partial, false),
        (missing_timing, UsageStatus::Partial, false),
    ] {
        let analyses = std::cell::Cell::new(0);
        let prepared = PreparedRecord::with_usage_analysis(record, |report| {
            analyses.set(analyses.get() + 1);
            pl_model::model::usage::analyze(report)
        })?;
        let sample = performance::sample_from_prepared(&prepared).unwrap();
        assert_eq!(analyses.get(), 1);
        assert_eq!(prepared.usage_status, Some(status));
        assert_eq!(sample.usage_status, status);
        assert_eq!(sample.throughput_valid, valid);
        let decoded = event::decode_record(&prepared.line)?;
        assert_eq!(decoded.usage_status, Some(status));
        assert_eq!(decoded.usage, prepared.usage);
        assert_eq!(decoded.throughput_sample().is_some(), valid);
        assert_eq!(
            prepared.hash,
            any_agent::context::content_hash(prepared.line.as_bytes())
        );
        assert_eq!(
            prepared.retained_bytes(),
            prepared.line.len() + 1 + std::mem::size_of::<bool>()
        );
    }
    let mut legacy = base.record.clone();
    legacy.usage_status = Some(UsageStatus::LegacyUnknown);
    let mut absent = base.record;
    absent.usage = None;
    absent.usage_status = None;
    for record in [legacy, absent] {
        let expected_status = record.usage_status;
        let prepared = PreparedRecord::with_usage_analysis(record, |_| {
            panic!("absent or legacy raw usage cannot supply a current analysis")
        })?;
        let sample = performance::sample_from_prepared(&prepared).unwrap();
        assert_eq!(prepared.usage_status, expected_status);
        assert!(!sample.throughput_valid);
    }
    Ok(())
}

#[test]
fn truncated_billing_drops_the_original_bound_throughput_fact() -> Result<()> {
    let CallMutation::Billing(base) = billing("thread")? else {
        unreachable!()
    };
    let mut record = base.record;
    record.retention = Some(CallRetention::Internal.as_str().into());
    record.diagnostic = Some("x".repeat(event::CALL_LOG_RECORD_MAX_BYTES));
    let analyses = std::cell::Cell::new(0);
    let prepared = PreparedRecord::with_usage_analysis(record, |report| {
        analyses.set(analyses.get() + 1);
        pl_model::model::usage::analyze(report)
    })?;
    assert_eq!(analyses.get(), 1);
    assert!(prepared.truncated);
    assert!(prepared.usage.is_none());
    assert!(prepared.timing.is_none());
    assert_eq!(
        prepared.usage_status,
        Some(any_agent::usage::UsageStatus::Partial),
        "fallback keeps the explanatory status without claiming retained raw counters"
    );
    assert_eq!(
        prepared.retention.as_deref(),
        Some(CallRetention::Internal.as_str())
    );
    let sample = performance::sample_from_prepared(&prepared).unwrap();
    assert!(!sample.throughput_valid);
    assert_eq!(sample.output_tokens, None);
    let decoded = event::decode_record(&prepared.line)?;
    assert!(
        !performance::sample_from_record(&decoded)
            .unwrap()
            .throughput_valid
    );
    assert_eq!(serde_json::to_string(&decoded)?, prepared.line);
    assert!(prepared.line.len() < event::CALL_LOG_RECORD_MAX_BYTES);
    assert_eq!(
        prepared.hash,
        any_agent::context::content_hash(prepared.line.as_bytes())
    );
    let bytes = prepared.retained_bytes();
    assert_eq!(
        CallMutation::Billing(Box::new(prepared)).estimated_bytes(),
        bytes
    );
    Ok(())
}

#[tokio::test]
async fn billing_ledger_deduplicates_replays_and_rejects_conflicting_identity() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    schema::seed_version_for_test(
        &path,
        13,
        "INSERT INTO call_usage_summary(root_thread_id,thread_id,purpose,cost_currency,amount,
             has_incomplete_usage,revision) VALUES('root','thread','','USD',1.25,1,1);
         INSERT INTO performance_samples(thread_id,call_id,completed_at)
             VALUES('thread','previous-call',1);",
    )
    .await?;
    let store = CallsStore::prepare(&path).await?;
    let record: InferenceBillingRecord = serde_json::from_value(serde_json::json!({
        "inferenceId": "call",
        "accountId": "fixture",
        "accounting": crate::InferenceAccounting::default(),
        "recordedAt": crate::unix_seconds(),
    }))?;
    for root in ["root", "root", "different-root"] {
        store.admit_billing(
            root,
            "thread",
            &record,
            CallStatus::Committed,
            CallRetention::Turn,
        )?;
    }
    let pending = drain_batch(&store.writer).into();
    let (_, failures, _) = apply_batch(&store.writer, &pending).await?;
    assert_eq!(failures.len(), 1);
    let row = store
        .writer
        .db
        .query_one_raw(statement(
            "SELECT COUNT(*) AS count, MIN(root_thread_id) AS root FROM api_call_ledger",
            vec![],
        ))
        .await?
        .context("ledger count")?;
    assert_eq!(row.try_get::<i64>("", "count")?, 1);
    assert_eq!(row.try_get::<String>("", "root")?, "root");
    let costs = store.session_cost_rollups().await?;
    assert_eq!(costs.len(), 1);
    assert!(costs[0].costs.standard.amounts.is_empty());
    assert!(costs[0].costs.actual.amounts.is_empty());
    assert_eq!(
        costs[0]
            .costs
            .standard
            .coverage
            .native_attempts
            .unknown_records,
        1
    );
    assert!(
        store
            .recent_performance_samples(10)
            .await?
            .iter()
            .any(|sample| sample.call_id == "previous-call")
    );
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn billing_sample_failure_rolls_back_ledger_and_preserves_other_items() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store
        .writer
        .db
        .execute_unprepared(
            "CREATE TABLE sample_probe(thread_id TEXT);
         CREATE TRIGGER reject_sample BEFORE UPDATE OF perf_source ON api_call_ledger
         WHEN NEW.thread_id='bad' BEGIN
           INSERT INTO sample_probe VALUES(NEW.thread_id);
           SELECT RAISE(FAIL,'injected sample failure');
         END;",
        )
        .await?;
    let pending = batch(vec![billing("first")?, billing("bad")?, billing("last")?]);
    let (completed, failures, deferred) = apply_batch(&store.writer, &pending).await?;
    assert_eq!(completed, 3);
    assert_eq!(failures.len(), 1);
    assert!(deferred.is_none());
    let rows = store
        .writer
        .db
        .query_all_raw(statement(
            "SELECT thread_id FROM call_log_index ORDER BY thread_id",
            vec![],
        ))
        .await?;
    let ids = rows
        .iter()
        .map(|row| row.try_get::<String>("", "thread_id"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(ids, ["first", "last"]);
    assert_eq!(store.recent_performance_samples(100).await?.len(), 2);
    assert!(
        store
            .writer
            .db
            .query_all_raw(statement("SELECT * FROM sample_probe", vec![]))
            .await?
            .is_empty()
    );
    assert_eq!(store.subscribe_materials().borrow().versions.performance, 1);
    assert_eq!(
        store.processed_ticket(),
        0,
        "the batch never confirms receipts itself"
    );
    // Failed accounting events are never handed to the diagnostic writer.
    let mut segments = tokio::fs::read_dir(temp.path().join("logs")).await?;
    let file = segments.next_entry().await?.unwrap();
    let text = tokio::fs::read_to_string(file.path()).await?;
    assert_eq!(text.lines().count(), 2);
    for line in text.lines() {
        event::decode_record(line)?;
    }
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn diagnostic_sync_failure_keeps_committed_billing_and_sample() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    struct FailingSync;
    impl log::SegmentSync for FailingSync {
        async fn sync_data(&self, _: &tokio::fs::File) -> Result<()> {
            bail!("injected call log sync failure")
        }
    }
    let pending = batch(vec![billing("thread")?]);
    let applied = apply_material_batch(&store.writer, &pending).await?;
    assert_eq!(applied.completed, 1);
    assert!(applied.failures.is_empty());
    let error = persist_diagnostics(&store.writer, &applied.diagnostics, FailingSync)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("injected call log sync failure"));
    assert!(indexed_bodies(&store).await?.is_empty());
    assert_eq!(store.recent_performance_samples(100).await?.len(), 1);
    assert_eq!(store.subscribe_materials().borrow().versions.performance, 1);
    assert!(!store.statistics_gap());
    assert!(
        apply_material_batch(&store.writer, &pending)
            .await?
            .diagnostics
            .is_empty()
    );
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn outer_commit_failure_cannot_publish_material_success() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let materials = store.subscribe_materials();
    store
        .writer
        .db
        .execute_unprepared(
            "CREATE TABLE commit_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE commit_probe(parent INTEGER REFERENCES commit_parent(id)
             DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_commit AFTER UPDATE OF perf_source ON api_call_ledger BEGIN
             INSERT INTO commit_probe VALUES(1);
         END;",
        )
        .await?;
    let pending = batch(vec![billing("thread")?]);
    assert!(
        apply_batch(&store.writer, &pending).await.is_err(),
        "the deferred constraint fails at the outer commit, not its savepoint"
    );
    assert!(store.recent_performance_samples(100).await?.is_empty());
    assert!(!materials.has_changed()?);
    assert_eq!(store.processed_ticket(), 0);
    store
        .writer
        .db
        .execute_unprepared("DROP TRIGGER reject_commit")
        .await?;
    let (completed, failures, deferred) = apply_batch(&store.writer, &pending).await?;
    assert_eq!(completed, 1);
    assert!(failures.is_empty());
    assert!(deferred.is_none());
    assert_eq!(materials.borrow().versions.performance, 1);
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn statistics_reads_do_not_wait_for_the_jsonl_lease() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let lease = store.writer.log.lock().await;
    let read =
        tokio::time::timeout(Duration::from_secs(2), store.read_performance_statistics()).await??;
    assert!(read.history.is_empty());
    assert!(read.summary.is_empty());
    let costs = store
        .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("not-present")?))
        .await?
        .rollup;
    assert!(costs.is_none());
    drop(lease);
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn acp_text_performance_is_durable_and_stays_out_of_native_summary() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("calls.sqlite");
    let store = CallsStore::open(&path).await?;
    let mut progress = store.subscribe_materials();
    // 同一 prompt 的终态（含正文估算）重放两次：只允许一条账本终态与一个估算样本。
    let terminal = AcpTerminalFact {
        agent: CallAgentKey::new("session-1", "agent-1")?,
        instance_id: "instance-1".into(),
        root_thread_id: "root".into(),
        thread_id: "text-thread".into(),
        run_id: None,
        record_id: "acp:generation:1".into(),
        completed_at: 1_700_000_000,
        observation_json: crate::test_support::acp_observation_json(
            "acp:generation:1",
            None,
            50,
            2_000,
        ),
        estimate: Some(AcpEstimateSample {
            account_id: "agy".into(),
            account_display_name: "Agy".into(),
            model_id: Some("gemini".into()),
            effort: None,
            output_tokens: 50,
            response_millis: 2_000,
        }),
    };
    for _ in 0..2 {
        store.admit_acp_terminal(terminal.clone())?;
    }
    wait_material_ticket(&mut progress, store.admitted_ticket()).await?;
    assert!(!store.statistics_gap(), "{:?}", store.last_error());
    store.close().await?;

    let reopened = CallsStore::open(&path).await?;
    let ledger = reopened
        .writer
        .db
        .query_all_raw(statement(
            "SELECT kind,inference_id,session_id,agent_id FROM api_call_ledger",
            vec![],
        ))
        .await?;
    assert_eq!(ledger.len(), 1, "one prompt settles exactly one terminal");
    assert_eq!(ledger[0].try_get::<String>("", "kind")?, "acp");
    assert_eq!(
        ledger[0].try_get::<String>("", "inference_id")?,
        "acp:generation:1"
    );
    assert_eq!(ledger[0].try_get::<String>("", "session_id")?, "session-1");
    assert_eq!(ledger[0].try_get::<String>("", "agent_id")?, "agent-1");
    let statistics = reopened.read_performance_statistics().await?;
    let history = statistics.history;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].call_id, "acp:generation:1");
    assert_eq!(
        history[0].purpose.as_deref(),
        Some(performance::ACP_TEXT_ESTIMATE)
    );
    assert_eq!(history[0].completion_tokens, Some(50));
    assert_eq!(history[0].response_millis, Some(2_000));
    assert_eq!(history[0].source, Source::AcpTextEstimate);
    assert_eq!(history[0].evidence, Evidence::Estimated);
    assert_eq!(history[0].unit, Some(ObservationUnit::AcpPrompt));
    assert_eq!(
        (
            history[0].session_id.as_deref(),
            history[0].agent_id.as_deref()
        ),
        (Some("session-1"), Some("agent-1"))
    );
    assert!(history[0].has_throughput_sample);
    assert!(statistics.summary.is_empty());
    let rollup = reopened
        .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("session-1")?))
        .await?
        .rollup;
    let rollup = rollup.context("committed cost projection")?;
    assert_eq!(rollup.session_id, "session-1");
    for dimension in [&rollup.costs.standard, &rollup.costs.actual] {
        assert_eq!(dimension.completeness, crate::CostCompleteness::Unknown);
        assert!(
            dimension.amounts.is_empty(),
            "text tokens are not charge evidence"
        );
        assert_eq!(
            dimension.coverage,
            crate::CostCoverage {
                unknown_records: 1,
                acp_prompts: crate::CostRecordCoverage {
                    unknown_records: 1,
                    ..Default::default()
                },
                ..Default::default()
            }
        );
    }
    reopened.close().await?;
    Ok(())
}

pub(super) async fn wait_material_ticket(
    progress: &mut watch::Receiver<CallsMaterialProgress>,
    ticket: u64,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if progress.borrow_and_update().processed_ticket >= ticket {
                return Ok::<_, anyhow::Error>(());
            }
            progress.changed().await?;
        }
    })
    .await?
}

fn attempt_effect(thread: &str, call: &str, sequence: u64) -> ThreadEffectBatch {
    ThreadEffectBatch {
        thread_id: thread.into(),
        sequence,
        committed_at: crate::unix_seconds(),
        attempt: Some(AttemptUpdate {
            request_metadata: None,
            usage_binding: None,
            tool_projection: None,
            turn_id: "turn".into(),
            attempt_id: call.into(),
            retry_of: None,
            input_revision: sequence,
            tools: Default::default(),
            outcome: AttemptOutcome::Running,
            input_estimate: None,
        }),
        ..Default::default()
    }
}

fn assert_empty_effect_unchanged(store: &CallsStore) -> Result<()> {
    let materials = store.subscribe_materials();
    let progress = materials.borrow().clone();
    let admitted = store.admitted_ticket();
    let processed = store.processed_ticket();
    let pressure = queue_pressure(&store.writer);
    let error = store.last_error();
    for sequence in [0, 1, u64::MAX] {
        store.record_effect(&ThreadEffectBatch {
            thread_id: "empty".into(),
            sequence,
            ..Default::default()
        });
    }
    assert_eq!(store.admitted_ticket(), admitted);
    assert_eq!(store.processed_ticket(), processed);
    let after = queue_pressure(&store.writer);
    assert_eq!(after.mutations, pressure.mutations);
    assert_eq!(after.bytes, pressure.bytes);
    assert_eq!(after.oldest_accepted_at, pressure.oldest_accepted_at);
    assert_eq!(*materials.borrow(), progress);
    assert!(!materials.has_changed()?);
    assert_eq!(store.last_error(), error);
    Ok(())
}

#[tokio::test]
async fn empty_material_is_noop_while_healthy_full_or_stopping() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    assert_empty_effect_unchanged(&store)?;
    assert_eq!(store.admitted_ticket(), 0);
    assert_eq!(store.queue_progress().pending_operations, 0);
    for index in 0..MAX_QUEUE_MUTATIONS {
        store.record_effect(&attempt_effect("thread", &format!("call-{index}"), 1));
    }
    assert_eq!(
        store.queue_progress().pending_operations,
        MAX_QUEUE_MUTATIONS as u64
    );
    assert_empty_effect_unchanged(&store)?;
    assert!(!store.statistics_gap());
    store.record_effect(&attempt_effect("thread", "overflow", 1));
    assert!(store.statistics_gap());
    assert_eq!(store.admitted_ticket(), MAX_QUEUE_MUTATIONS as u64);
    assert_empty_effect_unchanged(&store)?;
    store.stop_best_effort();
    assert_empty_effect_unchanged(&store)?;
    store.record_effect(&attempt_effect("thread", "stopped", 1));
    assert!(store.last_error().unwrap().contains("stopping"));
    assert_empty_effect_unchanged(&store)?;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn attempt_and_delivery_revisions_are_idempotent_without_effect_fences() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store
        .writer
        .db
        .execute_unprepared(
            "INSERT INTO legacy_call_fences VALUES('thread',99,98);
         CREATE TRIGGER forbid_fence_insert BEFORE INSERT ON legacy_call_fences
         BEGIN SELECT RAISE(ABORT,'production fence insert'); END;
         CREATE TRIGGER forbid_fence_update BEFORE UPDATE ON legacy_call_fences
         BEGIN SELECT RAISE(ABORT,'production fence update'); END;",
        )
        .await?;
    let mut effect = attempt_effect("thread", "shared-id", 1);
    effect.deliveries = vec![any_agent::thread::ToolDelivery {
        target: Default::default(),
        call_id: "shared-id".into(),
        tool_id: "tool".into(),
        output: any_agent::tool::ToolOutput::text("result".into()),
        delivered_context: vec![],
        outcome: any_agent::thread::ToolOutcome::Succeeded,
        cancellation_cause: None,
    }]
    .into();
    for sequence in [1, 1, 3, 2, 3] {
        effect.sequence = sequence;
        store.record_effect(&effect);
    }
    let pending = drain_batch(&store.writer).into();
    let (completed, failures, deferred) = apply_batch(&store.writer, &pending).await?;
    assert_eq!(completed, 5);
    assert!(failures.is_empty());
    assert!(deferred.is_none());
    let rows = store
        .writer
        .db
        .query_all_raw(statement(
            "SELECT kind,revision FROM call_log_index ORDER BY kind",
            vec![],
        ))
        .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].try_get::<String>("", "kind")?, "attempt");
    assert_eq!(rows[1].try_get::<String>("", "kind")?, "tool");
    for row in rows {
        assert_eq!(row.try_get::<i64>("", "revision")?, 3);
    }
    let fence = store.writer.db.query_one_raw(statement(
        "SELECT admitted_write_seq,durable_write_seq FROM legacy_call_fences WHERE thread_id='thread'",
        vec![],
    )).await?.unwrap();
    assert_eq!(fence.try_get::<i64>("", "admitted_write_seq")?, 99);
    assert_eq!(fence.try_get::<i64>("", "durable_write_seq")?, 98);
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn calls_write_target_preserves_a_committed_prefix_and_scopes_rejected_facts() -> Result<()> {
    use any_agent::thread::ApiCallEventSink as _;

    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    // Queue all mutations before starting the real writer, so the later rejection
    // cannot race the capture of the first target.
    let store = CallsStore::prepare(&path).await?;
    let healthy = store.native_call_sink("root", "healthy", Some(Arc::from("run-healthy")));
    let failing = store.native_call_sink("root", "failing", Some(Arc::from("run-failing")));
    let unknown = store.native_call_sink("root", "unknown", None);
    let mut invalid = super::native_call_fixture("bad", 11, 1.0)?;
    invalid.payload = any_agent::context::OpaquePayload::new("not-a-receipt", 1, "{}")?;
    healthy
        .try_admit_receipt(super::native_call_fixture("committed", 23, 1.0)?)
        .unwrap();
    let committed = store.freeze_write_target();
    failing.try_admit_receipt(invalid.clone()).unwrap();
    let isolated_run = store.freeze_run_write_target("run-healthy");
    let failed_run = store.freeze_run_write_target("run-failing");
    unknown.try_admit_receipt(invalid).unwrap();
    let unknown_scope = store.freeze_run_write_target("run-healthy");
    let other = CallsStore::prepare(&temp.path().join("other/calls.sqlite")).await?;
    assert!(matches!(
        other.flush_write_target(&committed).await,
        Err(CallsWriteError::WrongOwner)
    ));
    other.close().await?;

    store.start().await;
    let check = async {
        assert_eq!(
            store.flush_write_target(&committed).await?.through_ticket,
            1
        );
        assert_eq!(
            store
                .flush_write_target(&isolated_run)
                .await?
                .through_ticket,
            2
        );
        assert!(matches!(
            store.flush_write_target(&failed_run).await,
            Err(CallsWriteError::Gap {
                first_rejected: Some(2),
                unattributed: false,
                ..
            })
        ));
        assert!(matches!(
            store.flush_write_target(&unknown_scope).await,
            Err(CallsWriteError::Gap {
                first_rejected: Some(3),
                unattributed: true,
                ..
            })
        ));
        let final_target = store.seal_writer();
        store.join_writer().await?;
        assert!(matches!(
            store.flush_write_target(&final_target).await,
            Err(CallsWriteError::Gap {
                first_rejected: Some(2),
                unattributed: true,
                ..
            })
        ));

        let mut summary = any_agent::thread::UsageSummary::default();
        let rows = store
            .read_capture_page("healthy", "run-healthy", None, &mut summary)
            .await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].inference_id,
            pl_model::runtime::model_sub_attempt_id("committed", 0)
        );
        assert_eq!(rows[0].status, "committed");
        assert!(
            store
                .read_capture_page("failing", "run-failing", None, &mut Default::default())
                .await?
                .is_empty()
        );
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(10), check).await??;
    store.close_databases().await?;
    assert!(
        store
            .read_capture_page("healthy", "run-healthy", None, &mut Default::default())
            .await
            .is_err()
    );

    let reopened = CallsStore::prepare(&path).await?;
    let rows = reopened
        .read_capture_page("healthy", "run-healthy", None, &mut Default::default())
        .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].inference_id,
        pl_model::runtime::model_sub_attempt_id("committed", 0)
    );
    reopened.close().await?;
    Ok(())
}

#[tokio::test]
async fn deletion_drain_wakes_on_failure_or_exit_without_ticket_progress() -> Result<()> {
    for stopped in [false, true] {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
        store.writer.admit_mutation(billing("waiting")?)?;
        let ids = ["waiting".to_owned()];
        let mut drain = std::pin::pin!(store.delete_threads_and_agents(&ids, &[]));
        tokio::select! {
            biased;
            result = &mut drain => panic!("drain returned before writer verdict: {result:?}"),
            () = std::future::ready(()) => {}
        }
        if stopped {
            store.writer.finished.cancel();
        } else {
            worker::record_statistics_gap(&store.writer, "injected failure".into());
        }
        let error = tokio::time::timeout(Duration::from_secs(2), drain)
            .await?
            .unwrap_err();
        assert!(error.to_string().contains(if stopped {
            "stopped"
        } else {
            "injected failure"
        }));
    }
    Ok(())
}
