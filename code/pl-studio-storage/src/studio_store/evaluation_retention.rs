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
pub(crate) struct EvaluationRetention {
    stopped: CancellationToken,
    committed: std::sync::Arc<Notify>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl EvaluationRetention {
    pub(crate) async fn start(&self, db: &DatabaseConnection) {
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

    pub(crate) fn notify(&self) {
        self.committed.notify_one();
    }

    pub(crate) async fn close(&self) -> Result<()> {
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

pub(crate) async fn mark_pending(tx: &impl ConnectionTrait) -> Result<()> {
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
mod tests {
    use super::*;
    use crate::studio_store::schema::{LegacyAgentCloseUpgrade, migrate};
    use anyhow::{Result, ensure};

    struct NoLegacyCloseRows;
    impl LegacyAgentCloseUpgrade for NoLegacyCloseRows {
        async fn upgrade(db: &impl ConnectionTrait) -> Result<()> {
            ensure!(
                db.query_one_raw(Statement::from_string(
                    DatabaseBackend::Sqlite,
                    "SELECT 1 FROM studio_objects WHERE object_kind='agentClose'",
                ))
                .await?
                .is_none(),
                "retention fixture has no legacy AgentClose rows"
            );
            Ok(())
        }
    }

    #[tokio::test]
    async fn real_storage_retention_keeps_latest_thousand_and_watermarks_evicted_rows() -> Result<()>
    {
        let db = crate::product_database::connect_memory().await?;
        migrate::<NoLegacyCloseRows>(&db).await?;
        db.execute_unprepared(
            "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n < 1001)
             INSERT INTO agent_evaluations (
               agent_id,parent_agent_id,account_id,model_id,profile_id,mode,preference,turn_id,
               revision,task_category,outcome,quality,instruction_following,comment,created_at,updated_at,evaluation_scope,evaluation_model_id
             ) SELECT printf('agent-%04d',n),'parent','account','model','profile','profile','balanced',
               printf('turn-%04d',n),1,'coding','passed',4,5,'preserved rating',n,n,'legacy:account','model'
               FROM seq;
             UPDATE agent_evaluation_retention SET pending=1 WHERE singleton=1;",
        )
        .await?;

        let retention = EvaluationRetention::default();
        retention
            .start_with_clock(&db, || ClockSample {
                wall_ms: 1_000_000,
                monotonic: Instant::now(),
            })
            .await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let state = db
                    .query_one_raw(Statement::from_string(
                        DatabaseBackend::Sqlite,
                        "SELECT pending FROM agent_evaluation_retention WHERE singleton=1",
                    ))
                    .await?
                    .context("retention state exists in product schema")?;
                if !state.try_get::<bool>("", "pending")? {
                    break;
                }
                tokio::task::yield_now().await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;

        let retained = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT count(*),min(agent_id),max(agent_id) FROM agent_evaluations",
            ))
            .await?
            .context("retained evaluations")?;
        assert_eq!(retained.try_get_by_index::<i64>(0)?, 1000);
        assert_eq!(retained.try_get_by_index::<String>(1)?, "agent-0002");
        assert_eq!(retained.try_get_by_index::<String>(2)?, "agent-1001");
        let watermark = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT parent_agent_id,turn_id,revision FROM agent_evaluation_watermarks WHERE agent_id='agent-0001'",
            ))
            .await?
            .context("evicted evaluation watermark")?;
        assert_eq!(watermark.try_get_by_index::<String>(0)?, "parent");
        assert_eq!(watermark.try_get_by_index::<String>(1)?, "turn-0001");
        assert_eq!(watermark.try_get_by_index::<i64>(2)?, 1);
        use crate::agent_evaluations::{AgentEvaluations, EvaluationGroup};
        use pl_studio_protocol::{
            AgentEvaluationInput, AgentEvaluationWrite, EvaluateAgentRequest,
        };
        use std::num::NonZeroU32;

        let evaluations = AgentEvaluations::new(&db);
        let group = EvaluationGroup {
            scope: "legacy:account".into(),
            model_id: "model".into(),
        };
        let first = evaluations.page(&group, NonZeroU32::MIN).await?;
        let second = evaluations
            .page(&group, NonZeroU32::new(2).unwrap())
            .await?;
        assert!(first.has_more);
        assert_eq!(first.evaluations[0].agent_id, "agent-1001");
        assert_eq!(first.evaluations[9].agent_id, "agent-0992");
        assert_eq!(second.evaluations[0].agent_id, "agent-0991");
        let last = evaluations
            .page(&group, NonZeroU32::new(100).unwrap())
            .await?;
        assert!(!last.has_more);
        assert_eq!(last.evaluations[9].agent_id, "agent-0002");

        let mut candidate = first.evaluations[0].clone();
        candidate.agent_id = "agent-0001".into();
        candidate.turn_id = "turn-0001".into();
        candidate.updated_at = 2000;
        let mut request = EvaluateAgentRequest {
            target: candidate.agent_id.clone(),
            evaluation: AgentEvaluationInput {
                expected_turn_id: candidate.turn_id.clone(),
                expected_revision: 1,
                task_category: candidate.task_category,
                outcome: candidate.outcome,
                quality: candidate.quality,
                instruction_following: candidate.instruction_following,
                comment: candidate.comment.clone(),
            },
        };
        let error = evaluations
            .write(&request, candidate.clone(), &group)
            .await
            .expect_err("eviction must not allow replaying the old Turn");
        assert!(
            error.to_string().contains("evicted at revision 1"),
            "{error:#}"
        );
        candidate.turn_id = "followup".into();
        request.evaluation.expected_turn_id = candidate.turn_id.clone();
        request.evaluation.expected_revision = 0;
        let error = evaluations
            .write(&request, candidate.clone(), &group)
            .await
            .expect_err("the follow-up must use the deleted row's revision");
        assert!(error.to_string().contains("actual 1"), "{error:#}");
        request.evaluation.expected_revision = 1;
        let saved = evaluations.write(&request, candidate, &group).await?;
        assert_eq!(saved.write, AgentEvaluationWrite::Updated);
        assert_eq!(saved.evaluation.revision, 2);
        assert_eq!(saved.evaluation.created_at, 1);
        assert_eq!(saved.evaluation.turn_id, "followup");

        retention.close().await?;
        db.close().await?;
        Ok(())
    }
}
