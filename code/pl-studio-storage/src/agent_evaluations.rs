//! Indexed, transactionally updated final-task evaluations in the existing product database.
use anyhow::{Result, ensure};
use pl_studio_protocol::{
    AGENT_EVALUATION_WINDOW, AgentEvaluation, AgentEvaluationSummary, AgentEvaluationWrite,
    EvaluateAgentReceipt, EvaluateAgentRequest, LabeledEnum,
};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, QueryResult, Statement, TransactionTrait,
};
use std::num::NonZeroU32;

const COLUMNS: &str = "agent_id,parent_agent_id,account_id,model_id,effort,profile_id,mode,preference,turn_id,revision,task_category,outcome,quality,instruction_following,comment,created_at,updated_at";

/// Service/model identity used for shared evaluation projections; account ids are not service ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluationGroup {
    pub scope: String,
    pub model_id: String,
}

pub struct EvaluationPage {
    pub evaluations: Vec<AgentEvaluation>,
    pub has_more: bool,
}

pub struct AgentEvaluations<'a> {
    db: &'a DatabaseConnection,
    retention: Option<&'a crate::studio_store::evaluation_retention::EvaluationRetention>,
}

impl<'a> AgentEvaluations<'a> {
    pub fn new(db: &'a DatabaseConnection) -> Self {
        Self {
            db,
            retention: None,
        }
    }

    pub(crate) fn with_retention(
        db: &'a DatabaseConnection,
        retention: &'a crate::studio_store::evaluation_retention::EvaluationRetention,
    ) -> Self {
        Self {
            db,
            retention: Some(retention),
        }
    }

    /// Caller is the managed collaboration operation, holding the child admission permit until
    /// commit (or rollback) is known. Dropping a tool waiter never cancels this future.
    pub async fn write(
        &self,
        request: &EvaluateAgentRequest,
        mut candidate: AgentEvaluation,
        group: &EvaluationGroup,
    ) -> Result<EvaluateAgentReceipt> {
        request.evaluation.validate()?;
        let tx = self
            .db
            .begin_with_options(sea_orm::TransactionOptions {
                sqlite_transaction_mode: Some(sea_orm::SqliteTransactionMode::Immediate),
                ..Default::default()
            })
            .await?;
        let staged: Result<EvaluateAgentReceipt> = async {
        let previous = read_grouped(&tx, &request.target).await?;
        let write = if let Some(previous) = previous {
            ensure!(previous.1 == *group, "evaluation grouping identity conflict");
            let previous = previous.0;
            ensure!(previous.parent_agent_id == candidate.parent_agent_id && previous.model == candidate.model
                && previous.profile_id == candidate.profile_id && previous.mode == candidate.mode
                && previous.preference == candidate.preference, "evaluation frozen identity conflict");
            if previous.turn_id == request.evaluation.expected_turn_id {
                return replay_receipt(previous, request);
            }
            ensure!(request.evaluation.expected_revision == previous.revision,
                "evaluation revision conflict: expected {}, actual {}", request.evaluation.expected_revision, previous.revision);
            candidate.revision = previous.revision.checked_add(1).ok_or_else(|| anyhow::anyhow!("evaluation revision overflow"))?;
            candidate.created_at = previous.created_at;
            AgentEvaluationWrite::Updated
        } else if let Some(watermark) = tx.query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT parent_agent_id,turn_id,revision,created_at FROM agent_evaluation_watermarks WHERE agent_id=?",
            [request.target.clone().into()],
        )).await? {
            let revision = u64::try_from(watermark.try_get::<i64>("", "revision")?)?;
            ensure!(watermark.try_get::<String>("", "parent_agent_id")? == candidate.parent_agent_id,
                "evaluation caller differs from the original parent");
            ensure!(watermark.try_get::<String>("", "turn_id")? != request.evaluation.expected_turn_id,
                "evaluation for this final Turn was evicted at revision {revision}");
            ensure!(request.evaluation.expected_revision == revision,
                "evaluation revision conflict: expected {}, actual {revision}", request.evaluation.expected_revision);
            candidate.revision = revision.checked_add(1).ok_or_else(|| anyhow::anyhow!("evaluation revision overflow"))?;
            candidate.created_at = watermark.try_get("", "created_at")?;
            tx.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
                "DELETE FROM agent_evaluation_watermarks WHERE agent_id=?", [request.target.clone().into()])).await?;
            AgentEvaluationWrite::Updated
        } else {
            ensure!(request.evaluation.expected_revision == 0, "initial evaluation requires expectedRevision 0");
            candidate.revision = 1;
            AgentEvaluationWrite::Created
        };
        tx.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
            format!("INSERT INTO agent_evaluations ({COLUMNS},evaluation_scope,evaluation_model_id) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
                ON CONFLICT(agent_id) DO UPDATE SET turn_id=excluded.turn_id,revision=excluded.revision,
                task_category=excluded.task_category,outcome=excluded.outcome,quality=excluded.quality,
                instruction_following=excluded.instruction_following,comment=excluded.comment,updated_at=excluded.updated_at"),
            [candidate.agent_id.clone().into(), candidate.parent_agent_id.clone().into(),
                candidate.model.account_id.clone().into(), candidate.model.model_id.clone().into(), candidate.model.effort.clone().into(),
                candidate.profile_id.clone().into(), candidate.mode.label().into(), candidate.preference.label().into(),
                candidate.turn_id.clone().into(), i64::try_from(candidate.revision)?.into(), candidate.task_category.label().into(),
                candidate.outcome.label().into(), candidate.quality.map(i32::from).into(), candidate.instruction_following.map(i32::from).into(),
                candidate.comment.clone().into(), candidate.created_at.into(), candidate.updated_at.into(),
                group.scope.clone().into(), group.model_id.clone().into()])).await?;
        crate::studio_store::evaluation_retention::mark_pending(&tx).await?;
        Ok(receipt(candidate, write))
        }.await;
        match staged {
            Ok(receipt) => {
                tx.commit().await?;
                if let Some(retention) = self.retention {
                    retention.notify();
                }
                Ok(receipt)
            }
            Err(error) => {
                // Await rollback under the operation permit instead of relying on Drop cleanup.
                if let Err(rollback) = tx.rollback().await {
                    return Err(anyhow::anyhow!(
                        "evaluation failed ({error:#}); rollback failed ({rollback})"
                    ));
                }
                Err(error)
            }
        }
    }

    /// Replays an exact committed evaluation after child closure. Never writes a new rating.
    pub async fn replay(
        &self,
        caller: &str,
        request: &EvaluateAgentRequest,
    ) -> Result<EvaluateAgentReceipt> {
        let saved = read(self.db, &request.target)
            .await?
            .ok_or_else(|| anyhow::anyhow!("closed child has no committed evaluation to replay"))?;
        ensure!(
            saved.parent_agent_id == caller,
            "evaluation caller differs from the original parent"
        );
        replay_receipt(saved, request)
    }

    pub async fn recent(&self, account: &str, model: &str) -> Result<Vec<AgentEvaluation>> {
        let rows = self.db.query_all_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
            format!("SELECT {COLUMNS} FROM agent_evaluations WHERE account_id=? AND model_id=? ORDER BY updated_at DESC,agent_id DESC LIMIT 10"),
            [account.into(), model.into()])).await?;
        rows.into_iter().map(decode).collect()
    }

    pub async fn page(&self, group: &EvaluationGroup, page: NonZeroU32) -> Result<EvaluationPage> {
        let window = AGENT_EVALUATION_WINDOW as usize;
        let offset = i64::from(page.get() - 1) * i64::from(AGENT_EVALUATION_WINDOW);
        let mut rows = self.db.query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            format!("SELECT {COLUMNS} FROM agent_evaluations WHERE evaluation_scope=? AND evaluation_model_id=? ORDER BY updated_at DESC,agent_id DESC LIMIT {} OFFSET ?", window + 1),
            [group.scope.clone().into(), group.model_id.clone().into(), offset.into()],
        )).await?;
        let has_more = rows.len() > window;
        rows.truncate(window);
        Ok(EvaluationPage {
            evaluations: rows.into_iter().map(decode).collect::<Result<Vec<_>>>()?,
            has_more,
        })
    }

    pub async fn saved_child_evaluation(
        &self,
        caller: &str,
        child: &str,
    ) -> Result<Option<AgentEvaluation>> {
        self.db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                format!(
                    "SELECT {COLUMNS} FROM agent_evaluations WHERE agent_id=? AND parent_agent_id=?"
                ),
                [child.into(), caller.into()],
            ))
            .await?
            .map(decode)
            .transpose()
    }
}

async fn read_grouped(
    db: &impl ConnectionTrait,
    id: &str,
) -> Result<Option<(AgentEvaluation, EvaluationGroup)>> {
    db.query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
        format!("SELECT {COLUMNS},evaluation_scope,evaluation_model_id FROM agent_evaluations WHERE agent_id=?"),
        [id.into()])).await?.map(|row| {
            let group = EvaluationGroup {
                scope: row.try_get("", "evaluation_scope")?,
                model_id: row.try_get("", "evaluation_model_id")?,
            };
            Ok((decode(row)?, group))
        }).transpose()
}

async fn read(db: &impl ConnectionTrait, id: &str) -> Result<Option<AgentEvaluation>> {
    db.query_one_raw(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        format!("SELECT {COLUMNS} FROM agent_evaluations WHERE agent_id=?"),
        [id.into()],
    ))
    .await?
    .map(decode)
    .transpose()
}

fn decode(row: QueryResult) -> Result<AgentEvaluation> {
    let evaluation = AgentEvaluation {
        agent_id: row.try_get("", "agent_id")?,
        parent_agent_id: row.try_get("", "parent_agent_id")?,
        model: pl_studio_protocol::NewThreadModelRoute {
            account_id: row.try_get("", "account_id")?,
            model_id: row.try_get("", "model_id")?,
            effort: row.try_get("", "effort")?,
        },
        profile_id: row.try_get("", "profile_id")?,
        mode: pl_studio_protocol::DelegationMode::from_label(&row.try_get::<String>("", "mode")?)?,
        preference: pl_studio_protocol::DelegationPreference::from_label(
            &row.try_get::<String>("", "preference")?,
        )?,
        turn_id: row.try_get("", "turn_id")?,
        revision: u64::try_from(row.try_get::<i64>("", "revision")?)?,
        task_category: pl_studio_protocol::AgentTaskCategory::from_label(
            &row.try_get::<String>("", "task_category")?,
        )?,
        outcome: pl_studio_protocol::AgentEvaluationOutcome::from_label(
            &row.try_get::<String>("", "outcome")?,
        )?,
        quality: row
            .try_get::<Option<i32>>("", "quality")?
            .map(u8::try_from)
            .transpose()?,
        instruction_following: row
            .try_get::<Option<i32>>("", "instruction_following")?
            .map(u8::try_from)
            .transpose()?,
        comment: row.try_get("", "comment")?,
        created_at: row.try_get("", "created_at")?,
        updated_at: row.try_get("", "updated_at")?,
    };
    pl_studio_protocol::AgentEvaluationInput {
        expected_turn_id: evaluation.turn_id.clone(),
        expected_revision: evaluation.revision,
        task_category: evaluation.task_category,
        outcome: evaluation.outcome,
        quality: evaluation.quality,
        instruction_following: evaluation.instruction_following,
        comment: evaluation.comment.clone(),
    }
    .validate()?;
    Ok(evaluation)
}

fn replay_receipt(
    saved: AgentEvaluation,
    request: &EvaluateAgentRequest,
) -> Result<EvaluateAgentReceipt> {
    ensure!(
        same_content(&saved, request),
        "evaluation for the final Turn already exists at revision {} with different content",
        saved.revision
    );
    let revision = request.evaluation.expected_revision;
    ensure!(
        revision == saved.revision || revision.checked_add(1) == Some(saved.revision),
        "evaluation revision conflict: expected {revision}, actual {}",
        saved.revision
    );
    Ok(receipt(saved, AgentEvaluationWrite::Unchanged))
}

fn same_content(previous: &AgentEvaluation, request: &EvaluateAgentRequest) -> bool {
    previous.turn_id == request.evaluation.expected_turn_id
        && previous.task_category == request.evaluation.task_category
        && previous.outcome == request.evaluation.outcome
        && previous.quality == request.evaluation.quality
        && previous.instruction_following == request.evaluation.instruction_following
        && previous.comment == request.evaluation.comment
}

fn receipt(evaluation: AgentEvaluation, write: AgentEvaluationWrite) -> EvaluateAgentReceipt {
    EvaluateAgentReceipt {
        target: evaluation.agent_id.clone(),
        write,
        evaluation,
    }
}

/// Detail and its summary consume exactly the same bounded window, even during an update.
pub fn summarize_window(records: &[AgentEvaluation]) -> Result<AgentEvaluationSummary> {
    let mut summary = AgentEvaluationSummary::default();
    let mut quality = 0u32;
    let mut following = 0u32;
    for record in records.iter().take(AGENT_EVALUATION_WINDOW as usize) {
        match record.outcome {
            pl_studio_protocol::AgentEvaluationOutcome::Passed => summary.passed += 1,
            pl_studio_protocol::AgentEvaluationOutcome::Failed => summary.failed += 1,
            pl_studio_protocol::AgentEvaluationOutcome::NotRated => {
                summary.not_rated += 1;
                continue;
            }
        }
        summary.rated_samples += 1;
        quality += u32::from(
            record
                .quality
                .ok_or_else(|| anyhow::anyhow!("rated evaluation has no quality score"))?,
        );
        following += u32::from(record.instruction_following.ok_or_else(|| {
            anyhow::anyhow!("rated evaluation has no instruction-following score")
        })?);
    }
    if summary.rated_samples > 0 {
        summary.average_quality = Some(quality as f32 / summary.rated_samples as f32);
        summary.average_instruction_following =
            Some(following as f32 / summary.rated_samples as f32);
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_conflict_reports_saved_revision_and_same_content_is_unchanged() {
        let saved = AgentEvaluation {
            agent_id: "child".into(),
            parent_agent_id: "parent".into(),
            model: pl_studio_protocol::NewThreadModelRoute {
                account_id: "account".into(),
                model_id: "model".into(),
                effort: None,
            },
            profile_id: "profile".into(),
            mode: pl_studio_protocol::DelegationMode::Profile,
            preference: pl_studio_protocol::DelegationPreference::Balanced,
            turn_id: "turn".into(),
            revision: 7,
            task_category: pl_studio_protocol::AgentTaskCategory::Coding,
            outcome: pl_studio_protocol::AgentEvaluationOutcome::Passed,
            quality: Some(4),
            instruction_following: Some(5),
            comment: "saved evaluation comment".into(),
            created_at: 1,
            updated_at: 2,
        };
        let request = |comment: &str, expected_revision| EvaluateAgentRequest {
            target: "child".into(),
            evaluation: pl_studio_protocol::AgentEvaluationInput {
                expected_turn_id: "turn".into(),
                expected_revision,
                task_category: pl_studio_protocol::AgentTaskCategory::Coding,
                outcome: pl_studio_protocol::AgentEvaluationOutcome::Passed,
                quality: Some(4),
                instruction_following: Some(5),
                comment: comment.into(),
            },
        };

        let error = replay_receipt(saved.clone(), &request("changed retry comment", 0))
            .expect_err("different content for the same final Turn must conflict");
        let message = error.to_string();
        assert!(message.contains(&format!("already exists at revision {}", saved.revision)));
        assert!(!message.contains("saved evaluation comment"));

        let replay = replay_receipt(saved.clone(), &request(&saved.comment, saved.revision))
            .expect("same content may replay unchanged");
        assert_eq!(
            replay.write,
            pl_studio_protocol::AgentEvaluationWrite::Unchanged
        );
        assert_eq!(replay.evaluation.revision, saved.revision);
    }
}
