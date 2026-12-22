use super::*;

/// writer supervisor：worker panic 后重启；在途事实由等待方重试，不会被静默丢弃。
pub(super) async fn supervise_writer(shared: Arc<CallsWriter>) {
    let (diagnostics, receiver) = tokio::sync::mpsc::channel(8);
    let diagnostic_worker = tokio::spawn(run_diagnostics(shared.clone(), receiver));
    loop {
        let worker = tokio::spawn(run_writer(shared.clone(), diagnostics.clone()));
        let Err(error) = worker.await else {
            break;
        };
        let message = format!("call writer terminated unexpectedly: {error}");
        let lost_batch = shared.in_flight_mutations.load(Ordering::Acquire) > 0;
        clear_reservation(&shared);
        if lost_batch {
            // A panic can happen after SQL committed but before delivery of the
            // outcome. Never claim that uncertain interval for any affected run.
            {
                let mut progress = shared.progress();
                if let Some(first) = progress.processed.checked_add(1) {
                    progress.losses.record(None, Some(first));
                }
                progress.gap_records.record(
                    None,
                    crate::AdmissionGapReason::WriterPanic,
                    None,
                    crate::unix_seconds(),
                );
            }
            update_last_error(&shared, true, message);
        } else {
            record_last_error(&shared, message);
        }
        if shared.stopping.load(Ordering::Acquire) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        if shared.stopping.load(Ordering::Acquire) {
            break;
        }
    }
    const MAX_SHUTDOWN_GAP_RETRIES: usize = 5;
    let mut shutdown_retries = 0usize;
    if shared.progress().shutdown_gap_error.is_none() {
        while shared.progress().gap_records.has_unflushed() {
            match flush_pending_gaps(&shared).await {
                Ok(()) => {
                    shutdown_retries = 0;
                }
                Err(error) => {
                    shutdown_retries = shutdown_retries.saturating_add(1);
                    if shutdown_retries >= MAX_SHUTDOWN_GAP_RETRIES {
                        let message =
                            format!("failed to drain admission gaps during shutdown: {error}");
                        tracing::error!(%message);
                        shared.progress().shutdown_gap_error = Some(message.clone());
                        update_last_error(&shared, true, message);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20u64 << shutdown_retries.min(4)))
                        .await;
                }
            }
        }
    }
    drop(diagnostics);
    if let Err(error) = diagnostic_worker.await {
        tracing::warn!(%error, "call diagnostics worker stopped");
    }
}

async fn flush_pending_gaps(shared: &CallsWriter) -> Result<()> {
    let Some(batch) = shared.progress().gap_records.take_batch() else {
        return Ok(());
    };
    let tx = shared
        .db
        .begin_with_config(None, Some(sea_orm::AccessMode::ReadWrite))
        .await?;
    let deleted = shared
        .deleted_agents
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let _ = gaps::flush_batch_in_tx(&tx, &batch, |s, a| {
        deleted.contains(&(s.to_owned(), a.to_owned()))
    })
    .await?;
    tx.commit().await?;
    let mut progress = shared.progress();
    progress.gap_records.ack_flushed(batch.flush_id);
    if !progress.gap_records.has_unflushed() {
        progress.shutdown_gap_error = None;
    }
    Ok(())
}

/// 调用库写入循环按批推进已提交材料和处理水位。
async fn run_writer(
    shared: Arc<CallsWriter>,
    diagnostics: tokio::sync::mpsc::Sender<Vec<PreparedRecord>>,
) {
    let mut retries = 0usize;
    let mut gap_retries = 0usize;
    loop {
        let stopping = shared.stopping.load(Ordering::Acquire);
        let pressure = queue_pressure(&shared);
        if pressure.mutations == 0 {
            if shared.progress().gap_records.has_unflushed() {
                match flush_pending_gaps(&shared).await {
                    Ok(()) => {
                        gap_retries = 0;
                        // Re-check immediately so newly appended pending gaps drain without waiting.
                        continue;
                    }
                    Err(error) => {
                        gap_retries = gap_retries.saturating_add(1);
                        tracing::warn!(%error, gap_retries, "failed to flush pending statistics admission gaps; retaining immutable batch for retry");
                        if stopping && gap_retries >= 5 {
                            let message =
                                format!("failed to drain admission gaps during shutdown: {error}");
                            shared.progress().shutdown_gap_error = Some(message.clone());
                            update_last_error(&shared, true, message);
                            return;
                        }
                        let delay_ms = if stopping {
                            (20u64 << gap_retries.min(4)).min(200)
                        } else {
                            (50u64 << gap_retries.min(6)).min(2_000)
                        };
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                            () = shared.work_notify.notified() => {}
                        }
                        continue;
                    }
                }
            }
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
        let deferred = match apply_material_batch(&shared, &pending).await {
            Ok(AppliedBatch {
                completed,
                failures,
                changed_agents,
                revision,
                deferred,
                diagnostics: records,
            }) => {
                if !records.is_empty() && diagnostics.try_send(records).is_err() {
                    tracing::warn!("call diagnostic batch dropped");
                }
                if completed > 0 {
                    retries = 0;
                    let ticket = pending[completed - 1].ticket;
                    // No receipt may outrun the commit of the outer transaction.
                    finish_processed(
                        &shared,
                        ticket,
                        pending.iter().take(completed),
                        changed_agents.iter(),
                        revision,
                        true,
                        failures
                            .iter()
                            .map(|(index, failure)| (&pending[*index], failure.as_str())),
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
        if !failure.retryable || shared.stopping.load(Ordering::Acquire) {
            clear_reservation(&shared);
            if let Some(last) = pending.back() {
                finish_processed(
                    &shared,
                    last.ticket,
                    pending.iter(),
                    std::iter::empty(),
                    0,
                    false,
                    pending
                        .iter()
                        .map(|entry| (entry, failure.message.as_str())),
                );
            }
            continue;
        }
        record_last_error(&shared, failure.message.clone());
        requeue(&shared, pending);
        retries = retries.saturating_add(1);
        if shared.stopping.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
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

async fn run_diagnostics(
    shared: Arc<CallsWriter>,
    mut receiver: tokio::sync::mpsc::Receiver<Vec<PreparedRecord>>,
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
            records = receiver.recv() => {
                let Some(records) = records else { return };
                if let Err(error) = persist_diagnostics(&shared, &records, log::FileSync).await {
                    tracing::warn!(%error, "call diagnostic batch failed");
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
    failures: impl Iterator<Item = (&'a QueuedCallMutation, &'a str)>,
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
    for (_, message) in &failures {
        tracing::error!(error = %message, "call writer rejected a call fact");
    }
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
        for (entry, message) in failures {
            progress
                .losses
                .record(entry.mutation.export_run_id(), Some(entry.ticket));
            if let Some(agent) = entry.mutation.agent() {
                progress.agents.entry(agent.clone()).or_default().gap = true;
            }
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
