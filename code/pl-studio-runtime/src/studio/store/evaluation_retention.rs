//! Product-store-owned, event-driven retention for committed evaluations.
use anyhow::{Context, Result};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, SqliteTransactionMode, Statement,
    TransactionOptions, TransactionTrait,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::{
    sync::{Mutex, Notify},
    task::JoinHandle,
    time::{Instant, sleep_until},
};
use tokio_util::sync::CancellationToken;

const COOLDOWN_MS: i64 = 300_000;
const COOLDOWN: Duration = Duration::from_millis(COOLDOWN_MS as u64);

#[derive(Default)]
pub(super) struct EvaluationRetention {
    stopped: CancellationToken,
    committed: std::sync::Arc<Notify>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl EvaluationRetention {
    pub(super) async fn start(&self, db: &DatabaseConnection) {
        self.start_with_clock(db, ClockSample::now).await;
    }

    async fn start_with_clock(
        &self,
        db: &DatabaseConnection,
        clock: impl Fn() -> ClockSample + Send + Sync + 'static,
    ) {
        let mut worker = self.worker.lock().await;
        if worker.is_some() || self.stopped.is_cancelled() {
            return;
        }
        *worker = Some(tokio::spawn(run(
            db.clone(),
            self.stopped.clone(),
            self.committed.clone(),
            clock,
        )));
    }

    pub(super) fn notify(&self) {
        self.committed.notify_one();
    }

    pub(super) async fn close(&self) -> Result<()> {
        self.stopped.cancel();
        // Do not interrupt a transaction that is already admitted. The worker never takes
        // this lock; concurrent close callers wait for the same worker before closing SQLite.
        let mut worker = self.worker.lock().await;
        if let Some(running) = worker.as_mut() {
            let result = running.await;
            worker.take();
            result.context("evaluation retention worker failed")?;
        }
        Ok(())
    }
}

impl Drop for EvaluationRetention {
    fn drop(&mut self) {
        self.stopped.cancel();
    }
}

pub(super) async fn mark_pending(tx: &impl ConnectionTrait) -> Result<()> {
    let result = tx
        .execute_unprepared("UPDATE agent_evaluation_retention SET pending=1 WHERE singleton=1")
        .await?;
    anyhow::ensure!(
        result.rows_affected() == 1,
        "missing evaluation retention state"
    );
    Ok(())
}

async fn run(
    db: DatabaseConnection,
    stopped: CancellationToken,
    committed: std::sync::Arc<Notify>,
    clock: impl Fn() -> ClockSample + Send + Sync,
) {
    let mut cooldown = Cooldown::default();
    while !stopped.is_cancelled() {
        match step(&db, &clock, &mut cooldown).await {
            Ok(Next::Idle) => tokio::select! {
                _ = stopped.cancelled() => break,
                // Notify retains one permit even when a commit races the state read.
                _ = committed.notified() => {}
            },
            Ok(Next::Wait(deadline)) => tokio::select! {
                _ = stopped.cancelled() => break,
                _ = sleep_until(deadline) => {}
            },
            Err(error) => {
                tracing::warn!(%error, "evaluation retention did not complete; pending work remains durable");
                tokio::select! {
                    _ = stopped.cancelled() => break,
                    _ = tokio::time::sleep(COOLDOWN) => {}
                }
            }
        }
    }
}

enum Next {
    Idle,
    Wait(Instant),
}

#[derive(Clone, Copy)]
struct ClockSample {
    wall_ms: i64,
    monotonic: Instant,
}

#[derive(Default)]
struct Cooldown {
    persisted: Option<i64>,
    deadline: Option<Instant>,
}

impl Cooldown {
    fn observe(&mut self, persisted: Option<i64>, now: ClockSample) {
        if self.persisted == persisted {
            return;
        }
        self.persisted = persisted;
        // Translate the persisted wall time once on reopen, even if there is no pending
        // work yet. A future persisted time cannot be trusted after clock rollback:
        // reserve one full window from observation, not an unbounded wall-clock wait.
        self.deadline = persisted.map(|last| {
            let remaining = last
                .saturating_add(COOLDOWN_MS)
                .saturating_sub(now.wall_ms)
                .clamp(0, COOLDOWN_MS);
            now.monotonic + Duration::from_millis(remaining as u64)
        });
    }

    fn committed(&mut self, recorded_wall_ms: i64, completed: Instant) {
        // A local scan always starts a fresh monotonic window, even if consecutive
        // wall timestamps are equal or the wall clock has moved backwards.
        self.persisted = Some(recorded_wall_ms);
        self.deadline = Some(completed + COOLDOWN);
    }
}

enum Due {
    Idle,
    Wait(Instant),
    Scan,
}

async fn due(
    db: &impl ConnectionTrait,
    clock: &(impl Fn() -> ClockSample + Sync),
    cooldown: &mut Cooldown,
) -> Result<Due> {
    let state = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT pending,last_run_at_ms FROM agent_evaluation_retention WHERE singleton=1",
        ))
        .await?
        .context("missing evaluation retention state")?;
    let now = clock();
    cooldown.observe(state.try_get("", "last_run_at_ms")?, now);
    if !state.try_get::<bool>("", "pending")? {
        return Ok(Due::Idle);
    }
    Ok(match cooldown.deadline {
        Some(deadline) if deadline > now.monotonic => Due::Wait(deadline),
        _ => Due::Scan,
    })
}

async fn step(
    db: &DatabaseConnection,
    clock: &(impl Fn() -> ClockSample + Sync),
    cooldown: &mut Cooldown,
) -> Result<Next> {
    match due(db, clock, cooldown).await? {
        Due::Idle => return Ok(Next::Idle),
        Due::Wait(deadline) => return Ok(Next::Wait(deadline)),
        Due::Scan => {}
    }
    let tx = db
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    // Both the due check and the pending reset serialize with evaluation writes. A write
    // concurrent with a scan either belongs to that scan or atomically schedules the next.
    let staged: Result<(Next, Option<i64>)> = async {
        match due(&tx, clock, cooldown).await? {
            Due::Idle => return Ok((Next::Idle, None)),
            Due::Wait(deadline) => return Ok((Next::Wait(deadline), None)),
            Due::Scan => {}
        }
        tx.execute_unprepared(
            "INSERT INTO agent_evaluation_watermarks(agent_id,parent_agent_id,turn_id,revision,created_at)
             SELECT agent_id,parent_agent_id,turn_id,revision,created_at FROM (
                SELECT agent_id,parent_agent_id,turn_id,revision,created_at,
                       ROW_NUMBER() OVER (
                           PARTITION BY evaluation_scope,evaluation_model_id
                           ORDER BY updated_at DESC,agent_id DESC
                       ) AS position
                FROM agent_evaluations
             ) WHERE position > 1000;
             DELETE FROM agent_evaluations WHERE EXISTS (
                SELECT 1 FROM agent_evaluation_watermarks
                WHERE agent_evaluation_watermarks.agent_id=agent_evaluations.agent_id
             );",
        ).await?;
        let recorded_at = clock().wall_ms;
        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "UPDATE agent_evaluation_retention SET pending=0,last_run_at_ms=? WHERE singleton=1",
            [recorded_at.into()],
        )).await?;
        Ok((Next::Idle, Some(recorded_at)))
    }.await;
    match staged {
        Ok((next, recorded_at)) => {
            tx.commit().await?;
            if let Some(recorded_at) = recorded_at {
                cooldown.committed(recorded_at, clock().monotonic);
            }
            Ok(next)
        }
        Err(error) => {
            tx.rollback()
                .await
                .context("evaluation retention rollback failed")
                .map_err(|rollback| rollback.context(error.to_string()))?;
            Err(error)
        }
    }
}

impl ClockSample {
    fn now() -> Self {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            wall_ms: i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
            monotonic: Instant::now(),
        }
    }
}

#[cfg(test)]
#[path = "evaluation_retention_tests.rs"]
mod tests;
