//! The committed cost rollup schema and readers borrow the existing calls database.
//! The writer supplies the same aggregation material for its atomic database update.
use anyhow::{Context, Result};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, Value};

use crate::{CommittedCosts, CostSummary, SelectedCosts, TerminalObservation};

pub mod calls;
pub mod identity;
pub mod performance;
pub mod terminal;

use identity::CallAgentKey;

fn statement(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Sqlite, sql, values)
}

/// 单个 root 会话的费用聚合投影（由调用库摘要聚合得到）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionCostRollup {
    #[serde(rename = "root_thread_id")]
    pub session_id: String,
    pub costs: CostSummary,
    pub purpose_costs: Vec<PurposeCostRollup>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PurposeCostRollup {
    pub purpose: Option<String>,
    pub costs: CostSummary,
}

pub struct SessionCostRollupRead {
    pub ledger_clock: u64,
    pub scope_revision: u64,
    pub rollup: Option<SessionCostRollup>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(default)]
pub struct GroupedCosts {
    pub overall: CommittedCosts,
    // A JSON tuple preserves the distinction between an unattributed group and a named purpose.
    pub by_purpose: Vec<(Option<String>, CommittedCosts)>,
}

impl GroupedCosts {
    pub fn replace_aggregate(&mut self, before: Option<&Self>, after: Option<&Self>) -> Result<()> {
        self.overall.replace_aggregate(
            before.map(|part| &part.overall),
            after.map(|part| &part.overall),
        )?;
        for (material, retract) in [(before, true), (after, false)] {
            if let Some(material) = material {
                for (purpose, contribution) in &material.by_purpose {
                    let index = self.purpose_index(purpose, retract)?;
                    let costs = &mut self.by_purpose[index].1;
                    if retract {
                        costs.replace_aggregate(Some(contribution), None)?;
                    } else {
                        costs.replace_aggregate(None, Some(contribution))?;
                    }
                    self.clean_purpose(index);
                }
            }
        }
        Ok(())
    }

    pub fn apply_terminal(
        &mut self,
        observation: &TerminalObservation,
        retract: bool,
    ) -> Result<()> {
        self.apply_contribution(
            &observation.purpose,
            &SelectedCosts::from_uncovered_terminal(observation),
            retract,
        )
    }

    pub fn apply_contribution(
        &mut self,
        purpose: &Option<String>,
        selected: &SelectedCosts,
        retract: bool,
    ) -> Result<()> {
        if retract {
            self.overall.replace(Some(selected), None)?;
        } else {
            self.overall.replace(None, Some(selected))?;
        }
        self.apply_purpose(purpose, selected, retract)
    }

    fn apply_purpose(
        &mut self,
        purpose: &Option<String>,
        contribution: &SelectedCosts,
        retract: bool,
    ) -> Result<()> {
        let index = self.purpose_index(purpose, retract)?;
        let costs = &mut self.by_purpose[index].1;
        if retract {
            costs.replace(Some(contribution), None)?;
        } else {
            costs.replace(None, Some(contribution))?;
        }
        self.clean_purpose(index);
        Ok(())
    }

    fn purpose_index(&mut self, purpose: &Option<String>, retract: bool) -> Result<usize> {
        match self
            .by_purpose
            .binary_search_by(|(key, _)| key.cmp(purpose))
        {
            Ok(index) => Ok(index),
            Err(_) if retract => anyhow::bail!("cost contribution has no recorded purpose group"),
            Err(index) => {
                self.by_purpose
                    .insert(index, (purpose.clone(), CommittedCosts::default()));
                Ok(index)
            }
        }
    }

    fn clean_purpose(&mut self, index: usize) {
        if self.by_purpose[index].1 == CommittedCosts::default() {
            self.by_purpose.remove(index);
        }
    }

    pub fn encode(&self) -> Result<String> {
        if *self == Self::default() {
            Ok("{}".into())
        } else {
            Ok(serde_json::to_string(self)?)
        }
    }

    pub fn snapshot(&self) -> CostSummary {
        self.overall.snapshot()
    }

    pub fn session_rollup(&self, session_id: &str) -> Option<SessionCostRollup> {
        (*self != Self::default()).then(|| SessionCostRollup {
            session_id: session_id.to_owned(),
            costs: self.snapshot(),
            purpose_costs: self
                .by_purpose
                .iter()
                .map(|(purpose, costs)| PurposeCostRollup {
                    purpose: purpose.clone(),
                    costs: costs.snapshot(),
                })
                .collect(),
        })
    }
}

pub async fn projection_revision(db: &impl ConnectionTrait) -> Result<i64> {
    Ok(db
        .query_one_raw(statement(
            "SELECT cost_projection_revision FROM calls_meta WHERE id=1",
            vec![],
        ))
        .await?
        .context("missing calls metadata")?
        .try_get("", "cost_projection_revision")?)
}

pub async fn write_agent_costs(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    aggregate: &GroupedCosts,
    usage: Option<&crate::AgentUsageAccumulator>,
    revision: i64,
) -> Result<()> {
    let mut values = identity::agent_values(agent);
    values.extend([
        usage.map(serde_json::to_string).transpose()?.into(),
        aggregate.encode()?.into(),
        revision.into(),
        serde_json::to_string(&crate::AgentUsageAccumulator::default())?.into(),
    ]);
    db.execute_raw(statement(
        "INSERT INTO agent_statistics(session_id,agent_id,usage_json,cost_json,committed_revision)
         VALUES(?1,?2,COALESCE(?3,?6),?4,?5) ON CONFLICT(session_id,agent_id) DO UPDATE SET
            usage_json=COALESCE(?3,agent_statistics.usage_json),cost_json=excluded.cost_json,
            committed_revision=excluded.committed_revision",
        values,
    ))
    .await?;
    Ok(())
}

pub async fn write_session_costs(
    db: &impl ConnectionTrait,
    session: &str,
    aggregate: &GroupedCosts,
    revision: i64,
) -> Result<()> {
    db.execute_raw(statement(
        "INSERT INTO session_cost_rollups(session_id,aggregate_json,committed_revision)
         VALUES(?1,?2,?3) ON CONFLICT(session_id) DO UPDATE SET
           aggregate_json=excluded.aggregate_json,
           committed_revision=excluded.committed_revision",
        vec![session.into(), aggregate.encode()?.into(), revision.into()],
    ))
    .await?;
    Ok(())
}

pub async fn advance_projection_revision(db: &impl ConnectionTrait) -> Result<i64> {
    Ok(db
        .query_one_raw(statement(
            "UPDATE calls_meta SET cost_projection_revision=cost_projection_revision+1
             WHERE id=1 AND cost_projection_revision < 9223372036854775807
             RETURNING cost_projection_revision",
            vec![],
        ))
        .await?
        .context("missing or exhausted cost projection revision")?
        .try_get("", "cost_projection_revision")?)
}
