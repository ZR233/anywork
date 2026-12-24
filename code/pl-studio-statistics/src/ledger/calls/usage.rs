//! Scoped usage queries, plus the frozen schema 15 rebuild of historical carry.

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

/// Read the Agent and its explicitly attributable historical carry in one read cut.
pub(super) async fn read_agent(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<AgentUsageAccumulator> {
    let mut usage = AgentUsageAccumulator::default();
    for row in db
        .query_all_raw(statement(
            "WITH facts AS (
             SELECT 'apiAttempt' AS unit,'nativeApi' AS source,call_outcome AS outcome,
                    'measured' AS evidence,'missing' AS status,usage_terminal AS terminal,
                    usage_input AS input,usage_output AS output,usage_cache_read AS cache_read,
                    usage_cache_write AS cache_write,usage_reasoning AS reasoning,
                    usage_total AS total,NULL AS call_count
             FROM api_call_ledger WHERE session_id=?1 AND agent_id=?2
               AND kind='native' AND native_supplement_json IS NOT NULL
             UNION ALL
             SELECT body->>'$.unit',body->>'$.source',body->>'$.outcome',body->>'$.evidence',
                    body->>'$.usageStatus',NULL,
                    NULLIF(body->'$.usage.inputTokens','null'),
                    NULLIF(body->'$.usage.outputTokens','null'),
                    NULLIF(body->'$.usage.cacheReadTokens','null'),
                    NULLIF(body->'$.usage.cacheWriteTokens','null'),
                    NULLIF(body->'$.usage.reasoningTokens','null'),
                    NULLIF(body->'$.usage.totalTokens','null'),
                    NULLIF(body->'$.callCount','null')
             FROM (
                 SELECT COALESCE(effective_observation_json,observation_json) AS body
                 FROM api_call_ledger WHERE session_id=?1 AND agent_id=?2 AND kind='acp'
             )
         ) SELECT *,COUNT(*) AS copies FROM facts
           GROUP BY unit,source,outcome,evidence,status,terminal,input,output,cache_read,
                    cache_write,reasoning,total,call_count",
            agent_read::agent_values(agent),
        ))
        .await?
    {
        let enum_value =
            |column| -> Result<serde_json::Value> { Ok(row.try_get::<String>("", column)?.into()) };
        let counter = |column| -> Result<Option<u64>> {
            Ok(row
                .try_get::<Option<String>>("", column)?
                .map(|value| value.parse())
                .transpose()?)
        };
        let mut observation = agent_read::legacy_unknown_terminal(String::new(), None, 0);
        observation.unit = serde_json::from_value(enum_value("unit")?)?;
        observation.source = serde_json::from_value(enum_value("source")?)?;
        observation.outcome = serde_json::from_value(enum_value("outcome")?)?;
        observation.evidence = serde_json::from_value(enum_value("evidence")?)?;
        observation.usage_status = serde_json::from_value(enum_value("status")?)?;
        observation.usage = crate::UsageCounters {
            input_tokens: counter("input")?,
            output_tokens: counter("output")?,
            cache_read_tokens: counter("cache_read")?,
            cache_write_tokens: counter("cache_write")?,
            reasoning_tokens: counter("reasoning")?,
            total_tokens: counter("total")?,
        };
        observation.call_count = counter("call_count")?;
        let mut part = UsageContribution::from_terminal(
            &observation,
            row.try_get::<Option<bool>>("", "terminal")?,
        );
        let mut copies = u64::try_from(row.try_get::<i64>("", "copies")?)?;
        // The reversible reducer also merges repeated contributions exactly;
        // SQLite never narrows wide counters or substitutes zero for NULL.
        while copies != 0 {
            if copies & 1 != 0 {
                usage.apply_change(None, Some(&part))?;
            }
            copies >>= 1;
            if copies != 0 {
                let original = part;
                part.merge_from(&original)?;
            }
        }
    }
    for row in db
        .query_all_raw(statement(
            "SELECT recorded_at,inference_id,run_id,legacy_billing_evidence AS billing_json
         FROM api_call_ledger WHERE session_id=? AND agent_id=? AND kind='native'
           AND native_supplement_json IS NULL",
            agent_read::agent_values(agent),
        ))
        .await?
    {
        let (terminal, is_terminal) = agent_read::native_row_with_terminal(&row)?;
        usage.apply_change(
            None,
            Some(&UsageContribution::from_terminal(&terminal, is_terminal)),
        )?;
    }
    for row in db
        .query_all_raw(statement(
            "SELECT carry_json FROM legacy_usage_carry WHERE session_id=? AND agent_id=?",
            agent_read::agent_values(agent),
        ))
        .await?
    {
        let carry = serde_json::from_str(&row.try_get::<String>("", "carry_json")?)?;
        usage.apply_change(None, Some(&carry))?;
    }
    Ok(usage)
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
