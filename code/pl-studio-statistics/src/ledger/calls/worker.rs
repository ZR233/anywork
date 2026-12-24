use super::*;

struct DiagnosticBatch {
    #[cfg(feature = "benchmarks")]
    first: u64,
    #[cfg(feature = "benchmarks")]
    through: u64,
    records: Vec<PreparedRecord>,
}

#[cfg(feature = "benchmarks")]
struct DiagnosticWorkerTerminal(Arc<CallsWriter>);

#[cfg(feature = "benchmarks")]
impl Drop for DiagnosticWorkerTerminal {
    fn drop(&mut self) {
        // Also runs on panic and task abort; the sender is retained by CallsWriter, so
        // relying on watch channel closure would strand an explicit diagnostic waiter.
        self.0
            .diagnostic_progress
            .send_modify(|progress| progress.stopped = true);
    }
}

/// Writer supervisor: a panic may lose an in-flight batch, never certify it as committed.
pub(super) async fn supervise_writer(shared: Arc<CallsWriter>) {
    let (diagnostics, receiver) = tokio::sync::mpsc::channel(8);
    #[cfg(feature = "benchmarks")]
    let terminal = DiagnosticWorkerTerminal(shared.clone());
    let diagnostics_shared = shared.clone();
    let diagnostic_worker = tokio::spawn(async move {
        #[cfg(feature = "benchmarks")]
        let _terminal = terminal;
        run_diagnostics(diagnostics_shared, receiver).await;
    });
    let mut panics = 0u32;
    loop {
        let worker = tokio::spawn(run_writer(shared.clone(), diagnostics.clone()));
        let Err(error) = worker.await else {
            break;
        };
        panics += 1;
        let message = format!("call writer terminated unexpectedly: {error}");
        let lost_through = shared.in_flight_last_ticket.load(Ordering::Acquire);
        clear_reservation(&shared);
        if lost_through > shared.progress().processed {
            #[cfg(feature = "benchmarks")]
            let first_lost = shared.progress().processed + 1;
            // A panic can happen after SQL committed but before delivery of the
            // outcome. Never claim that uncertain interval for any affected run.
            let (crossings, exhausted) = {
                let mut progress = shared.progress();
                let crossings = progress.active_pending_crossings(lost_through);
                if let Some(first) = progress.processed.checked_add(1) {
                    progress.losses.record(None, Some(first));
                }
                progress
                    .gap_records
                    .record(None, crate::AdmissionGapReason::WriterPanic);
                progress.processed = progress.processed.max(lost_through);
                let exhausted = progress.invalidate_costs(crossings.iter().map(String::as_str));
                (crossings, exhausted)
            };
            publish_processed(&shared, lost_through);
            #[cfg(feature = "benchmarks")]
            shared.diagnostic_unavailable(first_lost);
            shared.wake_cost_sessions(crossings.iter().map(String::as_str));
            shared.wake_observation_exhaustion(exhausted);
            update_last_error(&shared, true, message);
        } else {
            record_last_error(&shared, message);
        }
        if shared.stopping.load(Ordering::Acquire) || panics >= 3 {
            shared.stopping.store(true, Ordering::Release);
            while let Some(last) = {
                let pending: VecDeque<_> = take_batch(&shared, false).into();
                if pending.is_empty() {
                    None
                } else {
                    let ticket = pending.back().expect("nonempty batch").ticket;
                    discard_batch(
                        &shared,
                        &pending,
                        "call writer panic retry limit exceeded",
                        crate::AdmissionGapReason::WriterPanic,
                    );
                    Some(ticket)
                }
            } {
                tracing::warn!(
                    last,
                    "call writer discarded queued statistics after repeated panics"
                );
            }
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        if shared.stopping.load(Ordering::Acquire) {
            break;
        }
    }
    drop(diagnostics);
    let mut diagnostic_worker = diagnostic_worker;
    match tokio::time::timeout(Duration::from_secs(3), &mut diagnostic_worker).await {
        Ok(Err(error)) => tracing::warn!(%error, "call diagnostics worker stopped"),
        Err(_) => {
            tracing::warn!(
                "call diagnostic drain exceeded shutdown deadline; discarding remaining diagnostics"
            );
            diagnostic_worker.abort();
            let _ = diagnostic_worker.await;
        }
        Ok(Ok(())) => {}
    }
}

/// 调用库写入循环按批推进已提交材料和处理水位。
async fn run_writer(
    shared: Arc<CallsWriter>,
    diagnostics: tokio::sync::mpsc::Sender<DiagnosticBatch>,
) {
    let mut retries = 0usize;
    let mut closing_since = None;
    loop {
        let stopping = shared.stopping.load(Ordering::Acquire);
        if stopping && closing_since.is_none() {
            closing_since = Some(tokio::time::Instant::now());
        }
        let pressure = queue_pressure(&shared);
        if pressure.mutations == 0 {
            if stopping {
                return;
            }
            shared.work_notify.notified().await;
            continue;
        }
        if pressure.bytes >= MAX_QUEUE_BYTES {
            tracing::warn!(
                mutations = pressure.mutations,
                bytes = pressure.bytes,
                oldest_age_ms = pressure
                    .oldest_accepted_at
                    .map_or(0, |oldest| oldest.elapsed().as_millis() as u64),
                "call writer queue is under pressure"
            );
        }
        let mut pending: VecDeque<QueuedCallMutation> = take_batch(&shared, true).into();
        if pending.is_empty() {
            continue;
        }
        let expired = closing_since.is_some_and(|since| since.elapsed() >= Duration::from_secs(5));
        let result = if expired {
            Err(anyhow::anyhow!(
                "call writer shutdown drain deadline exceeded"
            ))
        } else if let Some(since) = closing_since {
            match tokio::time::timeout_at(
                since + Duration::from_secs(5),
                apply_material_batch(&shared, &pending),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err(anyhow::anyhow!(
                    "call writer shutdown drain deadline exceeded"
                )),
            }
        } else {
            apply_material_batch(&shared, &pending).await
        };
        let deferred = match result {
            Ok(AppliedBatch {
                completed,
                failures,
                changed_agents,
                revision,
                deferred,
                diagnostics: records,
            }) => {
                if completed > 0 {
                    // The diagnostic channel never retains raw receipts or a second accounting
                    // backlog. Encoding and its byte cap are independent of ledger admission.
                    let mut compact = Vec::new();
                    let mut bytes = 0usize;
                    let mut dropped = 0u64;
                    for record in records {
                        match PreparedRecord::new(record.record) {
                            // The writer's material batch is already capped at 4 MiB. Do not
                            // discard normal diagnostic bodies merely because the entire batch
                            // exceeds the old 1 MiB diagnostic cap.
                            Ok(encoded)
                                if bytes.saturating_add(encoded.line.len()) <= MAX_BATCH_BYTES =>
                            {
                                bytes += encoded.line.len();
                                compact.push(encoded);
                            }
                            _ => dropped += 1,
                        }
                    }
                    let queued = compact.len() as u64;
                    #[cfg(feature = "benchmarks")]
                    let ticket = pending[completed - 1].ticket;
                    if (queued != 0 || cfg!(feature = "benchmarks"))
                        && diagnostics
                            .try_send(DiagnosticBatch {
                                #[cfg(feature = "benchmarks")]
                                first: pending[0].ticket,
                                #[cfg(feature = "benchmarks")]
                                through: ticket,
                                records: compact,
                            })
                            .is_err()
                    {
                        // Even an empty batch needs an ordered completion marker for explicit
                        // diagnostic barriers; never let a missing marker masquerade as success.
                        dropped += queued.max(1);
                    }
                    if dropped != 0 {
                        let count = shared
                            .diagnostic_drops
                            .fetch_add(dropped, Ordering::Relaxed)
                            .saturating_add(dropped);
                        #[cfg(feature = "benchmarks")]
                        shared.diagnostic_unavailable(pending[0].ticket);
                        if count.is_power_of_two() {
                            tracing::warn!(
                                count,
                                "call diagnostics dropped independently of committed accounting"
                            );
                        }
                    }
                }
                if completed > 0 {
                    retries = 0;
                    let ticket = pending[completed - 1].ticket;
                    #[cfg(feature = "benchmarks")]
                    for (index, _, _) in &failures {
                        shared.diagnostic_unavailable(pending[*index].ticket);
                    }
                    // No receipt may outrun the commit of the outer transaction.
                    finish_processed(
                        &shared,
                        ticket,
                        pending.iter().take(completed),
                        changed_agents.iter(),
                        revision,
                        true,
                        failures.iter().map(|(index, failure, reason)| {
                            (&pending[*index], failure.as_str(), *reason)
                        }),
                    );
                    pending.drain(..completed);
                }
                deferred
            }
            Err(error) => Some(classify_failure(error)),
        };
        let Some(failure) = deferred else {
            clear_reservation(&shared);
            continue;
        };
        retries = retries.saturating_add(1);
        if !failure.retryable || retries > 5 || expired {
            clear_reservation(&shared);
            discard_batch(&shared, &pending, &failure.message, failure.reason);
            continue;
        }
        record_last_error(&shared, failure.message.clone());
        requeue(&shared, pending);
        if shared.stopping.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        let backoff = if retries <= FAST_RETRIES {
            RETRY_BACKOFF * u32::try_from(retries).unwrap_or(u32::MAX)
        } else {
            let exponent = u32::try_from(retries.saturating_sub(FAST_RETRIES + 1))
                .unwrap_or(u32::MAX)
                .min(5);
            Duration::from_secs(1u64 << exponent).min(MAX_RETRY_BACKOFF)
        };
        tracing::warn!(
            attempt = retries,
            error = failure.message,
            "call writer retrying after a transient failure"
        );
        wait_for_retry(&shared, backoff).await;
    }
}

fn discard_batch(
    shared: &CallsWriter,
    pending: &VecDeque<QueuedCallMutation>,
    message: &str,
    reason: crate::AdmissionGapReason,
) {
    let Some(last) = pending.back() else { return };
    #[cfg(feature = "benchmarks")]
    shared.diagnostic_unavailable(pending[0].ticket);
    finish_processed(
        shared,
        last.ticket,
        pending.iter(),
        std::iter::empty(),
        0,
        false,
        pending.iter().map(|entry| (entry, message, reason)),
    );
}

async fn run_diagnostics(
    shared: Arc<CallsWriter>,
    mut receiver: tokio::sync::mpsc::Receiver<DiagnosticBatch>,
) {
    let mut timer = tokio::time::interval_at(
        tokio::time::Instant::now() + LOG_CLEANUP_INTERVAL,
        LOG_CLEANUP_INTERVAL,
    );
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = timer.tick() => {
                let mut log = shared.log.lock().await;
                if let Err(error) = maintenance(&shared.db, &mut log).await {
                    tracing::warn!(%error, "call log cleanup failed");
                }
            }
            batch = receiver.recv() => {
                let Some(batch) = batch else { return };
                if let Err(error) = persist_diagnostics(&shared, &batch.records, log::FileSync).await {
                    let lost = (batch.records.len() as u64).max(1);
                    let count = shared.diagnostic_drops.fetch_add(lost, Ordering::Relaxed)
                        .saturating_add(lost);
                    #[cfg(feature = "benchmarks")]
                    shared.diagnostic_unavailable(batch.first);
                    if count.is_power_of_two() || count == lost {
                        tracing::warn!(%error, count, "call diagnostic batch failed independently of accounting");
                    }
                } else {
                    #[cfg(feature = "benchmarks")]
                    shared.diagnostic_progress.send_modify(|progress| progress.through = batch.through);
                }
            }
        }
    }
}

pub(super) async fn persist_diagnostics(
    shared: &CallsWriter,
    records: &[PreparedRecord],
    sync: impl log::SegmentSync,
) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    #[cfg(feature = "benchmarks")]
    let lock_started = std::time::Instant::now();
    let mut log = shared.log.lock().await;
    #[cfg(feature = "benchmarks")]
    shared
        .observation
        .write_lock_acquired(lock_started.elapsed());
    log.repair_pending_index(&shared.db).await?;
    let now = crate::unix_seconds();
    let mut appended = Vec::new();
    for original in records {
        let encoded;
        let record = if original.billing.is_some() {
            match PreparedRecord::new(original.record.clone()) {
                Ok(record) => {
                    encoded = record;
                    &encoded
                }
                Err(error) => {
                    tracing::warn!(%error, "call diagnostic could not be encoded");
                    continue;
                }
            }
        } else {
            original
        };
        if deleted(shared, &record.thread_id)
            || now.saturating_sub(record.recorded_at) >= log::LOG_RETENTION_SECONDS
        {
            continue;
        }
        let current = shared
            .db
            .query_one_raw(statement(
                "SELECT revision FROM call_log_index WHERE thread_id=? AND call_id=? AND kind=?",
                vec![
                    record.thread_id.clone().into(),
                    record.call_id.clone().into(),
                    record.kind.clone().into(),
                ],
            ))
            .await?;
        if let Some(current) = current
            && current.try_get::<i64>("", "revision")? >= record.revision
        {
            continue;
        }
        let outcome = log
            .append(event::record_day(record.recorded_at), now, &record.line)
            .await?;
        appended.push((record.clone(), outcome));
    }
    log.sync_pending_with(sync).await?;
    if appended.is_empty() {
        return Ok(());
    }

    // No diagnostic file I/O is performed while the locator transaction is open.
    let tx = shared.db.begin().await?;
    for (record, outcome) in appended {
        prune_index(&tx, &outcome.removed).await?;
        #[cfg(feature = "benchmarks")]
        shared
            .observation
            .increment(observation::Metric::LogIndexWriteSql);
        index_record(
            &tx,
            &record,
            &record.hash,
            &outcome.record,
            record.truncated,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// 清理日志并回收索引；周期任务与启动路径共用。
pub(super) async fn maintenance(db: &DatabaseConnection, log: &mut CallLog) -> Result<()> {
    log.repair_pending_index(db).await?;
    let outcome = log.cleanup(crate::unix_seconds()).await;
    if !outcome.removed.is_empty() {
        let tx = db.begin().await?;
        prune_index(&tx, &outcome.removed).await?;
        tx.commit().await?;
    }
    if let Some(failure) = outcome.failure {
        return Err(failure).context("call log cleanup incomplete");
    }
    let root_dir = log.root_dir();
    schema::retry_pending_cleanup(db, &root_dir).await?;
    Ok(())
}

#[cfg(all(test, feature = "benchmarks"))]
mod diagnostic_barrier_tests {
    use super::*;

    #[tokio::test]
    async fn discarded_batch_advances_accounting_but_fails_diagnostic_barrier() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("discard.sqlite")).await?;
        let ticket =
            store.admit_mutation(super::super::storage_fault_tests::billing("discarded")?)?;
        let pending: VecDeque<_> = take_batch(&store.writer, false).into();
        discard_batch(
            &store.writer,
            &pending,
            "injected permanent batch failure",
            crate::AdmissionGapReason::Invalid,
        );
        assert_eq!(store.processed_ticket(), ticket);
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            store.wait_diagnostics_through(ticket),
        )
        .await?;
        assert!(result.is_err(), "lost diagnostic ticket must fail promptly");
        store.close().await
    }

    #[tokio::test]
    async fn completed_target_survives_normal_diagnostic_worker_stop() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::open(&temp.path().join("normal.sqlite")).await?;
        store.close().await?;
        assert!(store.wait_diagnostics_through(0).await.is_ok());
        let result =
            tokio::time::timeout(Duration::from_secs(1), store.wait_diagnostics_through(1)).await?;
        assert!(
            result.is_err(),
            "worker termination must wake impossible target"
        );
        Ok(())
    }

    #[tokio::test]
    async fn diagnostic_guard_publishes_panic_and_cancellation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let panicked = CallsStore::prepare(&temp.path().join("panic.sqlite")).await?;
        panicked
            .writer
            .diagnostic_progress
            .send_modify(|progress| progress.through = 1);
        let guard = DiagnosticWorkerTerminal(panicked.writer.clone());
        let task = tokio::spawn(async move {
            let _guard = guard;
            panic!("injected diagnostic worker panic");
        });
        assert!(task.await.is_err());
        assert!(panicked.wait_diagnostics_through(1).await.is_ok());
        assert!(panicked.wait_diagnostics_through(2).await.is_err());
        panicked.close().await?;

        let cancelled = CallsStore::prepare(&temp.path().join("cancel.sqlite")).await?;
        let guard = DiagnosticWorkerTerminal(cancelled.writer.clone());
        let task = tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        task.abort();
        assert!(task.await.is_err());
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            cancelled.wait_diagnostics_through(1),
        )
        .await?;
        assert!(
            result.is_err(),
            "cancelled diagnostic worker must wake waiter"
        );
        cancelled.close().await
    }
}

/// One disk commit per bounded batch. Each mutation uses a savepoint, so a bad statistics fact
/// cannot poison the remaining valid facts; a transient failure leaves that suffix queued.
async fn wait_for_retry(shared: &CallsWriter, backoff: Duration) {
    tokio::select! {
        _ = shared.retry_notify.notified() => {}
        _ = tokio::time::sleep(backoff) => {}
    }
}

/// 一次受理得到结论（提交或显式拒绝）后推进处理 ticket，不表示成功物化。
#[cfg(test)]
pub(super) fn advance_processed(shared: &CallsWriter, ticket: u64) {
    let (sessions, exhausted) = {
        let mut progress = shared.progress();
        let next = progress.processed.max(ticket);
        let sessions = progress.active_pending_crossings(next);
        progress.processed = next;
        let exhausted = progress.invalidate_costs(sessions.iter().map(String::as_str));
        (sessions, exhausted)
    };
    publish_processed(shared, ticket);
    shared.wake_cost_sessions(sessions.iter().map(String::as_str));
    shared.wake_observation_exhaustion(exhausted);
}

fn publish_processed(shared: &CallsWriter, ticket: u64) {
    shared.processed_ticket.send_if_modified(|processed| {
        if ticket <= *processed {
            return false;
        }
        *processed = ticket;
        true
    });
    shared.materials.send_if_modified(|progress| {
        if ticket <= progress.processed_ticket {
            return false;
        }
        progress.processed_ticket = ticket;
        true
    });
}

fn finish_processed<'a>(
    shared: &CallsWriter,
    ticket: u64,
    completed: impl Iterator<Item = &'a QueuedCallMutation>,
    changed_agents: impl Iterator<Item = &'a CallAgentKey>,
    revision: u64,
    clear_error: bool,
    failures: impl Iterator<Item = (&'a QueuedCallMutation, &'a str, crate::AdmissionGapReason)>,
) {
    let mut first = ticket;
    let mut count = 0u64;
    let mut sessions = BTreeSet::new();
    for entry in completed {
        first = first.min(entry.ticket);
        count += 1; // bounded writer batch
        sessions.extend(entry.mutation.cost_session());
    }
    let failures: Vec<_> = failures.collect();
    let (crossings, health_changed, exhausted) = {
        let mut progress = shared.progress();
        let before_status = progress.status;
        let before_gap = progress.gap;
        let before_error = progress.last_error.clone();
        let was_exhausted = progress.observation_exhausted;
        let next = progress.processed.max(ticket);
        let crossings = if progress.processed < ticket
            && (progress.processed.checked_add(1) != Some(first)
                || ticket - progress.processed != count)
        {
            progress.active_pending_crossings(next)
        } else {
            Vec::new()
        };
        if clear_error {
            progress.update_health(false, None);
        }
        progress.update_agent_commits(changed_agents, revision);
        for (entry, message, reason) in failures {
            progress
                .losses
                .record(entry.mutation.export_run_id(), Some(entry.ticket));
            if let Some(agent) = entry.mutation.agent() {
                progress.agents.entry(agent.clone()).or_default().gap = true;
            }
            progress.gap_records.record(entry.mutation.agent(), reason);
            progress.update_health(true, Some(message.to_owned()));
        }
        progress.processed = next;
        progress.invalidate_costs(
            sessions.iter().copied().chain(
                crossings
                    .iter()
                    .map(String::as_str)
                    .filter(|session| !sessions.contains(session)),
            ),
        );
        (
            crossings,
            before_status != progress.status
                || before_gap != progress.gap
                || before_error != progress.last_error,
            !was_exhausted && progress.observation_exhausted,
        )
    };
    if health_changed {
        publish_status(shared);
    }
    publish_processed(shared, ticket);
    shared.wake_cost_sessions(
        sessions.iter().copied().chain(
            crossings
                .iter()
                .map(String::as_str)
                .filter(|session| !sessions.contains(session)),
        ),
    );
    shared.wake_observation_exhaustion(exhausted);
}

pub(super) fn publish_status(shared: &CallsWriter) {
    // Diagnostics pair the queue and its stamp under this same lock.
    let queue = shared
        .queue
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    // While queue serializes compatibility publishers, sample the current
    // authority. Release progress before touching the watch.
    let (status, gap, error) = {
        let progress = shared.progress();
        (progress.status, progress.gap, progress.last_error.clone())
    };
    if shared.materials.send_if_modified(|progress| {
        if progress.versions.status == status
            && progress.last_error == error
            && progress.statistics_gap == gap
        {
            return false;
        }
        progress.last_error = error;
        progress.statistics_gap = gap;
        progress.versions.status = status;
        true
    }) {
        shared.queue_changed();
        drop(queue);
        shared.writer_health.send_replace(());
    }
}

#[cfg(any(test, feature = "benchmarks"))]
pub(super) fn record_statistics_gap(shared: &CallsWriter, message: String) {
    shared.record_admission_loss(None);
    update_last_error(shared, true, message);
}

/// An operation error is not evidence that an accounting fact was discarded.
/// Retained retry work and retryable maintenance errors must not latch a gap.
fn record_last_error(shared: &CallsWriter, message: String) {
    update_last_error(shared, false, message);
}

fn update_last_error(shared: &CallsWriter, gap: bool, message: String) {
    tracing::error!(error = message, "call writer is degraded");
    let exhausted = shared.progress().update_health(gap, Some(message));
    publish_status(shared);
    shared.wake_observation_exhaustion(exhausted);
}
