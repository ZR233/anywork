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
};
use tokio_util::sync::CancellationToken;

const COOLDOWN_MS: i64 = 300_000;

#[derive(Default)]
pub(super) struct EvaluationRetention {
    stopped: CancellationToken,
    committed: std::sync::Arc<Notify>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl EvaluationRetention {
    pub(super) async fn start(&self, db: &DatabaseConnection) {
        self.start_with_clock(db, unix_millis).await;
    }

    async fn start_with_clock(
        &self,
        db: &DatabaseConnection,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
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
    clock: impl Fn() -> i64 + Send + Sync,
) {
    while !stopped.is_cancelled() {
        match step(&db, &clock).await {
            Ok(Next::Idle) => tokio::select! {
                _ = stopped.cancelled() => break,
                // Notify retains one permit even when a commit races the state read.
                _ = committed.notified() => {}
            },
            Ok(Next::Wait(delay)) => tokio::select! {
                _ = stopped.cancelled() => break,
                _ = tokio::time::sleep(delay) => {}
            },
            Err(error) => {
                tracing::warn!(%error, "evaluation retention did not complete; pending work remains durable");
                tokio::select! {
                    _ = stopped.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_millis(COOLDOWN_MS as u64)) => {}
                }
            }
        }
    }
}

enum Next {
    Idle,
    Wait(Duration),
}

async fn due(db: &impl ConnectionTrait, now: i64) -> Result<Option<Duration>> {
    let state = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT pending,last_run_at_ms FROM agent_evaluation_retention WHERE singleton=1",
        ))
        .await?
        .context("missing evaluation retention state")?;
    if state.try_get::<bool>("", "pending")? {
        let wait = state
            .try_get::<Option<i64>>("", "last_run_at_ms")?
            .map_or(0, |last| {
                last.saturating_add(COOLDOWN_MS).saturating_sub(now).max(0)
            });
        return Ok(Some(Duration::from_millis(wait as u64)));
    }
    Ok(None)
}

async fn step(db: &DatabaseConnection, clock: &(impl Fn() -> i64 + Sync)) -> Result<Next> {
    match due(db, clock()).await? {
        None => return Ok(Next::Idle),
        Some(wait) if !wait.is_zero() => return Ok(Next::Wait(wait)),
        Some(_) => {}
    }
    let tx = db
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    // Both the due check and the pending reset serialize with evaluation writes. A write
    // concurrent with a scan either belongs to that scan or atomically schedules the next.
    let staged: Result<Next> = async {
        match due(&tx, clock()).await? {
            None => return Ok(Next::Idle),
            Some(wait) if !wait.is_zero() => return Ok(Next::Wait(wait)),
            Some(_) => {}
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
        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "UPDATE agent_evaluation_retention SET pending=0,last_run_at_ms=? WHERE singleton=1",
            [clock().into()],
        )).await?;
        Ok(Next::Idle)
    }.await;
    match staged {
        Ok(next) => {
            tx.commit().await?;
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

fn unix_millis() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
#[path = "evaluation_retention_tests.rs"]
mod tests;
