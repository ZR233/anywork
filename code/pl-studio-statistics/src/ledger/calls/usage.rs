//! Agent per-field usage material, maintained by the calls writer alongside its source facts.
//!
//! `record_native_thread` (the lossy single-`complete` bridge) is completely deleted.
//! Native receipts contribute directly via [`UsageContribution::from_terminal`]; thread deletion
//! retracts raw `api_call_ledger` rows via the same decoder used by migration and history,
//! preserving orphan legacy summaries with `LegacyUnknown` when no raw ledger rows exist.

use std::collections::BTreeSet;

use crate::{AgentUsageAccumulator, TerminalObservation, UsageContribution};

use super::*;

pub(super) struct UsageChange {
    pub(super) before: Option<UsageContribution>,
    pub(super) after: Option<UsageContribution>,
}

impl UsageChange {
    pub(super) fn terminal(
        before: Option<&TerminalObservation>,
        after: &TerminalObservation,
        is_terminal: Option<bool>,
    ) -> Self {
        Self {
            before: before.map(|obs| UsageContribution::from_terminal(obs, is_terminal)),
            after: Some(UsageContribution::from_terminal(after, is_terminal)),
        }
    }

    pub(super) fn native_receipt(
        receipt: &pl_model::runtime::ModelSubAttemptReceipt,
        run_id: Option<String>,
    ) -> Self {
        let is_terminal = receipt
            .billing
            .attempt
            .as_ref()
            .map(|attempt| attempt.usage_is_terminal);
        let terminal = agent_read::native_receipt_terminal(receipt, run_id);
        Self {
            before: None,
            after: Some(UsageContribution::from_terminal(&terminal, is_terminal)),
        }
    }
}

#[derive(Default)]
pub(super) struct UsageBatch(BTreeMap<CallAgentKey, AgentState>);

#[derive(Default)]
pub(super) struct AgentState {
    pub(super) usage: AgentUsageAccumulator,
    pub(super) costs: cost_material::GroupedCosts,
}

impl UsageBatch {
    pub(super) async fn apply(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        change: UsageChange,
    ) -> Result<()> {
        let aggregate = self.load(db, agent).await?;
        aggregate
            .usage
            .apply_change(change.before.as_ref(), change.after.as_ref())?;
        Ok(())
    }

    pub(super) async fn touch(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
    ) -> Result<()> {
        self.load(db, agent).await?;
        Ok(())
    }

    pub(super) async fn load(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
    ) -> Result<&mut AgentState> {
        use std::collections::btree_map::Entry;
        Ok(match self.0.entry(agent.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(read_state(db, agent).await?.0),
        })
    }

    pub(super) fn agents(&self) -> impl Iterator<Item = &CallAgentKey> {
        self.0.keys()
    }

    pub(super) fn into_entries(self) -> impl Iterator<Item = (CallAgentKey, AgentState)> {
        self.0.into_iter()
    }

    /// Retracts all contributions of `thread_id` directly from raw `api_call_ledger` rows
    /// (same decoder as migration and history). Only orphan legacy `call_usage_totals` rows
    /// with NO raw `api_call_ledger` rows fall back to `from_legacy_summary`.
    pub(super) async fn remove_thread(
        &mut self,
        db: &impl ConnectionTrait,
        thread_id: &str,
    ) -> Result<Vec<(CallAgentKey, TerminalObservation)>> {
        let thread_values = || vec![thread_id.into()];
        let mut saw_native_ledger = false;
        for row in db
            .query_all_raw(statement(
                "SELECT recorded_at,kind,inference_id,run_id,instance_id,billing_json,
                        observation_json,session_id,agent_id
                 FROM api_call_ledger
                 WHERE thread_id=? AND kind='native' AND session_id IS NOT NULL",
                thread_values(),
            ))
            .await?
        {
            saw_native_ledger = true;
            let agent = row_agent(&row)?;
            let (terminal, is_terminal) = agent_read::native_row_with_terminal(&row)?;
            let before = UsageContribution::from_terminal(&terminal, is_terminal);
            self.apply(
                db,
                &agent,
                UsageChange {
                    before: Some(before),
                    after: None,
                },
            )
            .await?;
        }
        if !saw_native_ledger
            && let Some(row) = db
                .query_one_raw(statement(
                    "SELECT session_id,agent_id,summary_json FROM call_usage_totals
                     WHERE thread_id=? AND session_id IS NOT NULL",
                    thread_values(),
                ))
                .await?
        {
            let agent = row_agent(&row)?;
            let summary: any_agent::thread::UsageSummary =
                serde_json::from_str(&row.try_get::<String>("", "summary_json")?)?;
            let before = UsageContribution::from_legacy_summary(&summary);
            self.apply(
                db,
                &agent,
                UsageChange {
                    before: Some(before),
                    after: None,
                },
            )
            .await?;
        }
        let mut acp = Vec::new();
        for row in db
            .query_all_raw(statement(
                "SELECT session_id,agent_id,
                        COALESCE(effective_observation_json,observation_json) AS observation_json
                 FROM api_call_ledger WHERE thread_id=? AND kind='acp' AND session_id IS NOT NULL",
                thread_values(),
            ))
            .await?
        {
            let agent = row_agent(&row)?;
            let terminal: TerminalObservation =
                serde_json::from_str(&row.try_get::<String>("", "observation_json")?)?;
            let before = UsageContribution::from_terminal(&terminal, None);
            self.apply(
                db,
                &agent,
                UsageChange {
                    before: Some(before),
                    after: None,
                },
            )
            .await?;
            acp.push((agent, terminal));
        }
        Ok(acp)
    }
}

pub(super) fn row_agent(row: &sea_orm::QueryResult) -> Result<CallAgentKey> {
    CallAgentKey::new(
        row.try_get::<String>("", "session_id")?,
        row.try_get::<String>("", "agent_id")?,
    )
}

async fn read_state(db: &impl ConnectionTrait, agent: &CallAgentKey) -> Result<(AgentState, u64)> {
    let row = db
        .query_one_raw(statement(
            "SELECT usage_json,cost_json,committed_revision FROM agent_statistics WHERE session_id=? AND agent_id=?",
            agent_read::agent_values(agent),
        ))
        .await?;
    row.map(|row| {
        Ok((
            AgentState {
                usage: serde_json::from_str(&row.try_get::<String>("", "usage_json")?)?,
                costs: serde_json::from_str(&row.try_get::<String>("", "cost_json")?)?,
            },
            u64::try_from(row.try_get::<i64>("", "committed_revision")?)?,
        ))
    })
    .transpose()
    .map(Option::unwrap_or_default)
}

pub(super) async fn write(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    state: &AgentUsageAccumulator,
    revision: i64,
) -> Result<()> {
    let mut values = agent_read::agent_values(agent);
    values.extend([serde_json::to_string(state)?.into(), revision.into()]);
    db.execute_raw(statement(
        "INSERT INTO agent_statistics(session_id,agent_id,usage_json,committed_revision)
         VALUES(?,?,?,?) ON CONFLICT(session_id,agent_id) DO UPDATE SET
         usage_json=excluded.usage_json, committed_revision=excluded.committed_revision",
        values,
    ))
    .await?;
    Ok(())
}

/// Rebuilds `call_usage_totals` and `agent_statistics.usage_json` from raw `api_call_ledger` JSON
/// in keyset batches of 512 rows, preserving orphan legacy `call_usage_totals` rows with
/// `LegacyUnknown` and never touching raw ledger, cost, or legacy tables.
///
/// Used by both maintenance revision 4 (from schema 13) and schema `14 -> 15` (`user_version = 6`).
pub(super) async fn rebuild_from_ledger(db: &impl ConnectionTrait) -> Result<bool> {
    const BATCH_LIMIT: i64 = 512;
    let version = summary::projection_revision(db).await?;
    let mut thread_summaries: BTreeMap<String, any_agent::thread::UsageSummary> = BTreeMap::new();
    let mut thread_owners: BTreeMap<String, CallAgentKey> = BTreeMap::new();
    let mut agent_states: BTreeMap<CallAgentKey, AgentUsageAccumulator> = BTreeMap::new();
    let mut seen_native_threads: BTreeSet<String> = BTreeSet::new();

    // Keyset scan over api_call_ledger ordered by primary key (kind, inference_id).
    let mut cursor: Option<(String, String)> = None;
    loop {
        let (predicate, mut params) = match &cursor {
            Some((kind, inference_id)) => (
                "WHERE (kind, inference_id) > (?, ?)",
                vec![kind.clone().into(), inference_id.clone().into()],
            ),
            None => ("", Vec::new()),
        };
        params.push(BATCH_LIMIT.into());
        let rows = db
            .query_all_raw(statement(
                &format!(
                    "SELECT recorded_at, kind, inference_id, thread_id, run_id, instance_id,
                            billing_json, COALESCE(effective_observation_json, observation_json) AS observation_json,
                            session_id, agent_id
                     FROM api_call_ledger {predicate}
                     ORDER BY kind, inference_id
                     LIMIT ?"
                ),
                params,
            ))
            .await?;
        if rows.is_empty() {
            break;
        }
        let batch_len = rows.len();
        for row in &rows {
            let kind: String = row.try_get("", "kind")?;
            let inference_id: String = row.try_get("", "inference_id")?;
            let thread_id: String = row.try_get("", "thread_id")?;
            let session_id: Option<String> = row.try_get("", "session_id")?;
            let agent_id: Option<String> = row.try_get("", "agent_id")?;
            let agent = match (session_id, agent_id) {
                (Some(session), Some(agent)) if !session.is_empty() && !agent.is_empty() => {
                    Some(CallAgentKey::new(session, agent)?)
                }
                _ => None,
            };
            match kind.as_str() {
                "native" => {
                    seen_native_threads.insert(thread_id.clone());
                    let (terminal, is_terminal, receipt_opt) =
                        agent_read::native_row_decoded(row)?;
                    if let Some(receipt) = receipt_opt {
                        let summary = thread_summaries.entry(thread_id.clone()).or_default();
                        native::fold_receipt(summary, &thread_id, &receipt);
                    }
                    if let Some(agent) = agent {
                        thread_owners
                            .entry(thread_id.clone())
                            .or_insert_with(|| agent.clone());
                        let contribution = UsageContribution::from_terminal(&terminal, is_terminal);
                        agent_states
                            .entry(agent)
                            .or_default()
                            .apply_change(None, Some(&contribution))?;
                    }
                }
                "acp" => {
                    let json: String = row
                        .try_get::<Option<String>>("", "observation_json")?
                        .context("ACP ledger row is missing its observation")?;
                    let terminal: TerminalObservation = serde_json::from_str(&json)?;
                    if let Some(agent) = agent {
                        let contribution = UsageContribution::from_terminal(&terminal, None);
                        agent_states
                            .entry(agent)
                            .or_default()
                            .apply_change(None, Some(&contribution))?;
                    }
                }
                _ => {}
            }
            cursor = Some((kind, inference_id));
        }
        if i64::try_from(batch_len)? < BATCH_LIMIT {
            break;
        }
    }

    // Preserve orphan legacy `call_usage_totals` rows with NO raw `api_call_ledger` rows.
    let existing_totals = db
        .query_all_raw(statement(
            "SELECT thread_id, summary_json, session_id, agent_id FROM call_usage_totals",
            vec![],
        ))
        .await?;
    for row in &existing_totals {
        let thread_id: String = row.try_get("", "thread_id")?;
        let session_id: Option<String> = row.try_get("", "session_id")?;
        let agent_id: Option<String> = row.try_get("", "agent_id")?;
        let existing_agent = match (session_id, agent_id) {
            (Some(session), Some(agent)) if !session.is_empty() && !agent.is_empty() => {
                Some(CallAgentKey::new(session, agent)?)
            }
            _ => None,
        };
        if let Some(agent) = &existing_agent {
            thread_owners
                .entry(thread_id.clone())
                .or_insert_with(|| agent.clone());
        }
        if !seen_native_threads.contains(&thread_id) {
            let summary: any_agent::thread::UsageSummary =
                serde_json::from_str(&row.try_get::<String>("", "summary_json")?)?;
            let contribution = UsageContribution::from_legacy_summary(&summary);
            if let Some(agent) = existing_agent {
                agent_states
                    .entry(agent)
                    .or_default()
                    .apply_change(None, Some(&contribution))?;
            }
            // Keep the orphan summary row intact in `call_usage_totals`.
        }
    }

    // Write rebuilt `call_usage_totals` rows for threads backed by raw ledger receipts.
    for (thread_id, summary) in &thread_summaries {
        let owner = thread_owners.get(thread_id);
        db.execute_raw(statement(
            "INSERT INTO call_usage_totals(thread_id, summary_json, session_id, agent_id)
             VALUES(?,?,?,?)
             ON CONFLICT(thread_id) DO UPDATE SET
                summary_json=excluded.summary_json,
                session_id=COALESCE(call_usage_totals.session_id, excluded.session_id),
                agent_id=COALESCE(call_usage_totals.agent_id, excluded.agent_id)",
            vec![
                thread_id.clone().into(),
                serde_json::to_string(summary)?.into(),
                owner.map(|agent| agent.session_id.clone()).into(),
                owner.map(|agent| agent.agent_id.clone()).into(),
            ],
        ))
        .await?;
    }

    // Write rebuilt `agent_statistics.usage_json` without touching `cost_json`.
    let mut changed = false;
    let existing_agents = db
        .query_all_raw(statement(
            "SELECT session_id, agent_id, usage_json FROM agent_statistics",
            vec![],
        ))
        .await?;
    for row in &existing_agents {
        let session_id: String = row.try_get("", "session_id")?;
        let agent_id: String = row.try_get("", "agent_id")?;
        let agent = CallAgentKey {
            session_id,
            agent_id,
        };
        let old_json: String = row.try_get("", "usage_json")?;
        let new_state = agent_states.get(&agent).copied().unwrap_or_default();
        let new_json = serde_json::to_string(&new_state)?;
        if new_json != old_json {
            write(db, &agent, &new_state, version).await?;
            changed = true;
        }
    }
    for (agent, state) in &agent_states {
        let mut values = agent_read::agent_values(agent);
        values.extend([serde_json::to_string(state)?.into(), version.into()]);
        let inserted = db
            .execute_raw(statement(
                "INSERT INTO agent_statistics(session_id, agent_id, usage_json, committed_revision)
                 VALUES(?,?,?,?)
                 ON CONFLICT(session_id, agent_id) DO NOTHING",
                values,
            ))
            .await?;
        if inserted.rows_affected() > 0 {
            changed = true;
        }
    }
    Ok(changed)
}

pub(super) async fn migrate(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "CREATE TABLE agent_statistics (
            session_id TEXT NOT NULL, agent_id TEXT NOT NULL,
            usage_json TEXT NOT NULL, cost_json TEXT NOT NULL DEFAULT '{}',
            committed_revision INTEGER NOT NULL,
            PRIMARY KEY(session_id, agent_id)
        ) WITHOUT ROWID",
    )
    .await?;
    let _ = rebuild_from_ledger(db).await?;
    Ok(())
}
