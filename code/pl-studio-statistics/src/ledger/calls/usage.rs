//! Agent per-field usage material, maintained by the calls writer alongside its source facts.
//!
//! `record_native_thread` (the lossy single-`complete` bridge) is completely deleted.
//! Native receipts contribute directly via [`UsageContribution::from_terminal`]; historical
//! thread usage that cannot be reconstructed from raw ledger rows is stored explicitly with
//! provenance in `legacy_usage_carry` (never as fake API receipts or calls).
//!
//! Incremental adds, Schema 15 rebuilds, and thread deletions all share the single reversible
//! [`AgentUsageAccumulator`] reducer. Thread deletion ALWAYS retracts the thread's
//! `legacy_usage_carry` row (if any) regardless of whether raw ledger rows also exist.

use std::collections::{BTreeMap, BTreeSet};

use crate::{AgentUsageAccumulator, Source, TerminalObservation, UsageContribution};

use super::*;

pub(super) const CREATE_LEGACY_CARRY_TABLE_SQL: &str =
    "CREATE TABLE IF NOT EXISTS legacy_usage_carry (
    thread_id TEXT PRIMARY KEY,
    session_id TEXT,
    agent_id TEXT,
    carry_json TEXT NOT NULL,
    provenance TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS legacy_usage_carry_by_agent
    ON legacy_usage_carry(session_id, agent_id)
    WHERE session_id IS NOT NULL AND agent_id IS NOT NULL;";

pub(super) async fn migrate(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "CREATE TABLE IF NOT EXISTS agent_statistics (
            session_id TEXT NOT NULL, agent_id TEXT NOT NULL,
            usage_json TEXT NOT NULL, cost_json TEXT NOT NULL DEFAULT '{}',
            committed_revision INTEGER NOT NULL,
            PRIMARY KEY(session_id, agent_id)
        ) WITHOUT ROWID",
    )
    .await?;
    db.execute_unprepared(CREATE_LEGACY_CARRY_TABLE_SQL).await?;
    let _ = rebuild_from_ledger(db).await?;
    Ok(())
}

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
    /// (V1/V2/V3 via the shared decoder) AND unconditionally retracts any `legacy_usage_carry`
    /// row for `thread_id` (never gated on whether raw ledger rows also exist).
    pub(super) async fn remove_thread(
        &mut self,
        db: &impl ConnectionTrait,
        thread_id: &str,
    ) -> Result<Vec<(CallAgentKey, TerminalObservation)>> {
        let thread_values = || vec![thread_id.into()];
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
        // ALWAYS retract explicit `legacy_usage_carry` even when raw native receipts were also
        // added after migration!
        if let Some(row) = db
            .query_one_raw(statement(
                "SELECT session_id,agent_id,carry_json FROM legacy_usage_carry
                 WHERE thread_id=? AND session_id IS NOT NULL AND agent_id IS NOT NULL",
                thread_values(),
            ))
            .await?
        {
            let agent = row_agent(&row)?;
            let carry: UsageContribution =
                serde_json::from_str(&row.try_get::<String>("", "carry_json")?)?;
            self.apply(
                db,
                &agent,
                UsageChange {
                    before: Some(carry),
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

/// Rebuilds `call_usage_totals`, `legacy_usage_carry`, and `agent_statistics.usage_json` from
/// raw `api_call_ledger` JSON (V1/V2/V3) in keyset batches of 512 rows.
///
/// - Leaves raw ledger rows, cost tables, and legacy summaries untouched.
/// - Reuses any already-persisted `legacy_usage_carry` rows so repeated rebuilds are 100%
///   idempotent.
/// - For threads with an old `call_usage_totals` row and no carry yet:
///   - Without raw native rows: persists `provenance = "legacy_only"`.
///   - With raw native rows: computes non-negative lower-bound residual (`old - raw` per field,
///     `legacy_unknown = 1, reported = 0`) and persists `provenance = "legacy_overlap_lower_bound"`
///     whenever any field exceeds raw or any raw row failed decoding.
pub(super) async fn rebuild_from_ledger(db: &impl ConnectionTrait) -> Result<bool> {
    const BATCH_LIMIT: i64 = 512;
    let version = summary::projection_revision(db).await?;
    let mut thread_summaries: BTreeMap<String, any_agent::thread::UsageSummary> = BTreeMap::new();
    let mut thread_owners: BTreeMap<String, CallAgentKey> = BTreeMap::new();
    let mut thread_raw_contrib: BTreeMap<String, UsageContribution> = BTreeMap::new();
    let mut agent_states: BTreeMap<CallAgentKey, AgentUsageAccumulator> = BTreeMap::new();
    let mut seen_native_threads: BTreeSet<String> = BTreeSet::new();
    let mut undecodable_threads: BTreeSet<String> = BTreeSet::new();

    // Load any existing explicit `legacy_usage_carry` rows first (guarantees idempotency).
    let mut carry_rows: BTreeMap<String, (Option<CallAgentKey>, UsageContribution, String)> =
        BTreeMap::new();
    for row in db
        .query_all_raw(statement(
            "SELECT thread_id, session_id, agent_id, carry_json, provenance
             FROM legacy_usage_carry",
            vec![],
        ))
        .await?
    {
        let thread_id: String = row.try_get("", "thread_id")?;
        let session_id: Option<String> = row.try_get("", "session_id")?;
        let agent_id: Option<String> = row.try_get("", "agent_id")?;
        let owner = match (session_id, agent_id) {
            (Some(session), Some(agent)) if !session.is_empty() && !agent.is_empty() => {
                Some(CallAgentKey::new(session, agent)?)
            }
            _ => None,
        };
        let carry: UsageContribution =
            serde_json::from_str(&row.try_get::<String>("", "carry_json")?)?;
        let provenance: String = row.try_get("", "provenance")?;
        if let Some(agent) = &owner {
            thread_owners
                .entry(thread_id.clone())
                .or_insert_with(|| agent.clone());
        }
        carry_rows.insert(thread_id, (owner, carry, provenance));
    }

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
                    let (terminal, is_terminal, receipt_opt) = agent_read::native_row_decoded(row)?;
                    if terminal.source == Source::LegacyUnknown && receipt_opt.is_none() {
                        undecodable_threads.insert(thread_id.clone());
                    }
                    let summary = thread_summaries.entry(thread_id.clone()).or_default();
                    if let Some(receipt) = receipt_opt {
                        native::fold_receipt(summary, &thread_id, &receipt);
                    } else if terminal.source != Source::LegacyUnknown {
                        // Include decodable V1/V2 rows in the rebuilt thread summary too!
                        native::fold_terminal(summary, &thread_id, &terminal, is_terminal);
                    }
                    let contribution = UsageContribution::from_terminal(&terminal, is_terminal);
                    thread_raw_contrib
                        .entry(thread_id.clone())
                        .or_default()
                        .merge_from(&contribution)?;
                    if let Some(agent) = agent {
                        thread_owners
                            .entry(thread_id.clone())
                            .or_insert_with(|| agent.clone());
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

    // Derive explicit `legacy_usage_carry` entries for any thread that had an old
    // `call_usage_totals` row and does NOT already have a persisted carry row.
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
        if carry_rows.contains_key(&thread_id) {
            continue;
        }
        let summary: any_agent::thread::UsageSummary =
            serde_json::from_str(&row.try_get::<String>("", "summary_json")?)?;
        if !seen_native_threads.contains(&thread_id) {
            let carry = UsageContribution::from_legacy_summary(&summary);
            let owner = existing_agent.or_else(|| thread_owners.get(&thread_id).cloned());
            carry_rows.insert(thread_id, (owner, carry, "legacy_only".to_owned()));
        } else {
            let raw_sum = thread_raw_contrib
                .get(&thread_id)
                .cloned()
                .unwrap_or_default();
            let has_undecodable = undecodable_threads.contains(&thread_id);
            if let Some(carry) =
                UsageContribution::legacy_residual(&raw_sum, &summary, has_undecodable)
            {
                let owner = existing_agent.or_else(|| thread_owners.get(&thread_id).cloned());
                carry_rows.insert(
                    thread_id,
                    (owner, carry, "legacy_overlap_lower_bound".to_owned()),
                );
            }
        }
    }

    // Persist explicit `legacy_usage_carry` rows and fold them into `agent_states` via the single reducer.
    for (thread_id, (owner, carry, provenance)) in &carry_rows {
        let resolved_owner = owner.as_ref().or_else(|| thread_owners.get(thread_id));
        db.execute_raw(statement(
            "INSERT INTO legacy_usage_carry(thread_id, session_id, agent_id, carry_json, provenance)
             VALUES(?,?,?,?,?)
             ON CONFLICT(thread_id) DO UPDATE SET
                session_id=COALESCE(legacy_usage_carry.session_id, excluded.session_id),
                agent_id=COALESCE(legacy_usage_carry.agent_id, excluded.agent_id)",
            vec![
                thread_id.clone().into(),
                resolved_owner.map(|agent| agent.session_id.clone()).into(),
                resolved_owner.map(|agent| agent.agent_id.clone()).into(),
                serde_json::to_string(carry)?.into(),
                provenance.clone().into(),
            ],
        ))
        .await?;
        if let Some(agent) = resolved_owner {
            agent_states
                .entry(agent.clone())
                .or_default()
                .apply_change(None, Some(carry))?;
        }
    }

    // Keep `call_usage_totals` strictly raw-only once historical carry lives in `legacy_usage_carry`
    // so `read_thread_usage` (`raw + carry`) never double-counts legacy-only threads.
    for (thread_id, (_, _, provenance)) in &carry_rows {
        if provenance == "legacy_only" && !seen_native_threads.contains(thread_id) {
            db.execute_raw(statement(
                "DELETE FROM call_usage_totals WHERE thread_id=?",
                vec![thread_id.clone().into()],
            ))
            .await?;
        }
    }

    // Write rebuilt raw-only `call_usage_totals` rows for threads backed by raw ledger receipts.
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
