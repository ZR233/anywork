//! root/thread/purpose 维度的累计费用摘要。
//!
//! 新调用在账本事务内累加。版本字段仅由显式的旧库迁移消费。

use super::*;
use pl_studio_statistics::CostSummary;

/// 旧版本摘要的编码，用于验证或迁移已经保存的摘要。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionUsageProjection {
    pub(crate) root_thread_id: String,
    pub(crate) thread_id: String,
    /// 旧版生成该摘要时的 History 事件位置。
    pub(crate) revision: u64,
    pub(crate) has_unpriced_usage: bool,
    pub(crate) has_incomplete_usage: bool,
    pub(crate) purpose_costs: Vec<PurposeUsageProjection>,
}

/// 单个 purpose 的绝对累计投影。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PurposeUsageProjection {
    pub(crate) purpose: Option<String>,
    pub(crate) estimated_costs: Vec<LegacyCostAmount>,
}

/// 无费用仅标记未定价用量的行的占位币种；真实币种不会为空。
const UNPRICED_CURRENCY: &str = "";

/// 迁移时先把旧 `model_calls` 的累计费用保全为摘要（revision 0）。
pub(super) async fn migrate_from_legacy(db: &impl ConnectionTrait) -> Result<()> {
    use pl_model::model::checked_add_decimal;
    use pl_studio_statistics::Decimal;

    // This is historical diagnostic material only. Keep SQLite's stored
    // scalar spelling, never a REAL aggregate or a current tariff estimate.
    let rows = db
        .query_all_raw(statement(
            "SELECT root_thread_id,thread_id,COALESCE(purpose,'') AS purpose,cost_currency,
                CAST(cost_amount AS TEXT) AS amount,has_unpriced_usage
         FROM model_calls
         WHERE terminal=1 AND root_thread_id IS NOT NULL
           AND cost_currency IS NOT NULL AND cost_amount IS NOT NULL",
            vec![],
        ))
        .await?;
    let mut totals = BTreeMap::<(String, String, String, String), (Decimal, bool)>::new();
    for row in rows {
        let key = (
            row.try_get("", "root_thread_id")?,
            row.try_get("", "thread_id")?,
            row.try_get("", "purpose")?,
            row.try_get("", "cost_currency")?,
        );
        let text: String = row.try_get("", "amount")?;
        let amount = if text.contains(['e', 'E']) {
            Decimal::from_scientific(&text)
        } else {
            Decimal::from_str_exact(&text)
        }
        .context("legacy call amount cannot be recovered as a decimal")?;
        let total = totals.entry(key).or_default();
        total.0 = checked_add_decimal(total.0, amount)
            .context("legacy diagnostic call amount exceeds decimal capacity")?;
        total.1 |= row.try_get::<i64>("", "has_unpriced_usage")? != 0;
    }
    for ((root, thread, purpose, currency), (amount, unpriced)) in totals {
        db.execute_raw(statement(
            "INSERT INTO call_usage_summary(
                root_thread_id,thread_id,purpose,cost_currency,amount,has_unpriced_usage,revision)
             VALUES(?,?,?,?,?,?,0)
             ON CONFLICT(root_thread_id,thread_id,purpose,cost_currency) DO UPDATE SET
                amount=excluded.amount,
                has_unpriced_usage=MAX(call_usage_summary.has_unpriced_usage,excluded.has_unpriced_usage)",
            vec![root.into(),thread.into(),purpose.into(),currency.into(),
                 amount.normalize().to_string().into(),i64::from(unpriced).into()],
        )).await?;
    }
    db.execute_raw(statement(
        "INSERT INTO call_usage_summary(
            root_thread_id,thread_id,purpose,cost_currency,amount,has_unpriced_usage,revision)
         SELECT root_thread_id,thread_id,COALESCE(purpose,''),?,0.0,1,0
         FROM model_calls
         WHERE terminal=1 AND root_thread_id IS NOT NULL AND has_unpriced_usage=1
           AND (cost_currency IS NULL OR cost_amount IS NULL)
         GROUP BY root_thread_id,thread_id,COALESCE(purpose,'')
         ON CONFLICT(root_thread_id,thread_id,purpose,cost_currency) DO UPDATE SET
            has_unpriced_usage=1",
        vec![UNPRICED_CURRENCY.into()],
    ))
    .await?;
    Ok(())
}

/// The ungrouped key is not a JSON value. Grouped keys encode `Option<String>`,
/// so an unattributed group cannot collide with a literal purpose.
#[cfg(test)]
const ALL_PURPOSES: &str = "";

#[cfg(test)]
type SummaryMaterial = BTreeMap<(String, String, String), CostSummary>;

#[cfg(test)]
pub(super) async fn read_material(
    db: &impl ConnectionTrait,
    agent: Option<&CallAgentKey>,
) -> Result<SummaryMaterial> {
    let agents = match agent {
        Some(agent) => vec![agent.clone()],
        None => db
            .query_all_raw(statement(
                "SELECT session_id,agent_id FROM agent_statistics ORDER BY session_id,agent_id",
                vec![],
            ))
            .await?
            .iter()
            .map(|row| {
                Ok(CallAgentKey {
                    session_id: row.try_get("", "session_id")?,
                    agent_id: row.try_get("", "agent_id")?,
                })
            })
            .collect::<Result<_>>()?,
    };
    let mut rows = SummaryMaterial::new();
    for agent in agents {
        let costs = cost_material::read_agent_costs(db, &agent).await?;
        let Some(rollup) = costs.session_rollup(&agent.session_id) else {
            continue;
        };
        let key = |purpose| (agent.session_id.clone(), agent.agent_id.clone(), purpose);
        rows.insert(key(ALL_PURPOSES.into()), rollup.costs);
        for purpose in rollup.purpose_costs {
            rows.insert(key(serde_json::to_string(&purpose.purpose)?), purpose.costs);
        }
    }
    Ok(rows)
}

/// Read one committed projection per session; never scan agent material on this path.
pub(super) async fn read_session_rollup(
    db: &impl ConnectionTrait,
    session_id: Option<&str>,
    #[cfg(feature = "benchmarks")] observation: &observation::Observation,
) -> Result<SessionCostRollupRead> {
    #[cfg(feature = "benchmarks")]
    observation.increment(observation::Metric::SummaryReadSql);
    // Capture the material and its last committed change in the same statement.
    let row = db
        .query_one_raw(statement(
            "SELECT r.session_id, m.cost_projection_revision, r.committed_revision,
                    r.aggregate_json
             FROM calls_meta m LEFT JOIN session_cost_rollups r ON r.session_id=? WHERE m.id=1",
            vec![session_id.map(str::to_owned).into()],
        ))
        .await?
        .context("missing calls metadata")?;
    decode_session_rollup(&row)
}

/// A full-state query uses the same keyed rows and a single SQLite snapshot.
pub(super) async fn read_session_rollups_for(
    db: &impl ConnectionTrait,
    sessions: &[&pl_protocol::SessionId],
    #[cfg(feature = "benchmarks")] observation: &observation::Observation,
) -> Result<BTreeMap<String, Result<SessionCostRollupRead>>> {
    if sessions.is_empty() {
        return Ok(BTreeMap::new());
    }
    #[cfg(feature = "benchmarks")]
    observation.increment(observation::Metric::SummaryReadSql);
    // Keep the requested IDs on the outside of the join and bind them once.
    let rows = db
        .query_all_raw(statement(
            "WITH matching AS (
                 SELECT r.session_id, r.committed_revision, r.aggregate_json
                 FROM json_each(?1) ids
                 CROSS JOIN session_cost_rollups r ON r.session_id=ids.value
             )
             SELECT r.session_id, m.cost_projection_revision, r.committed_revision,
                    r.aggregate_json
             FROM calls_meta m LEFT JOIN matching r ON TRUE WHERE m.id=1",
            vec![serde_json::to_string(sessions)?.into()],
        ))
        .await?;
    ensure!(!rows.is_empty(), "missing calls metadata");
    let mut results = BTreeMap::new();
    for row in rows {
        if let Some(id) = row.try_get::<Option<String>>("", "session_id")? {
            let decoded = decode_session_rollup(&row);
            if decoded.as_ref().is_err()
                || decoded.as_ref().is_ok_and(|value| value.rollup.is_some())
            {
                results.insert(id, decoded);
            }
        }
    }
    Ok(results)
}

fn decode_session_rollup(row: &sea_orm::QueryResult) -> Result<SessionCostRollupRead> {
    let rollup = row
        .try_get::<Option<String>>("", "session_id")?
        .map(|session| decode_aggregate_rollup(row, &session))
        .transpose()?
        .flatten();
    Ok(SessionCostRollupRead {
        ledger_clock: u64::try_from(row.try_get::<i64>("", "cost_projection_revision")?)?,
        scope_revision: u64::try_from(
            row.try_get::<Option<i64>>("", "committed_revision")?
                .unwrap_or(0),
        )?,
        rollup,
    })
}

#[cfg(any(test, feature = "benchmarks"))]
pub(super) async fn read_rollups(
    db: &impl ConnectionTrait,
    #[cfg(feature = "benchmarks")] observation: &observation::Observation,
) -> Result<Vec<SessionCostRollup>> {
    #[cfg(feature = "benchmarks")]
    observation.increment(observation::Metric::SummaryReadSql);
    read_session_rollups(db).await
}

fn decode_aggregate_rollup(
    row: &sea_orm::QueryResult,
    session_id: &str,
) -> Result<Option<SessionCostRollup>> {
    let aggregate: cost_material::GroupedCosts =
        serde_json::from_str(&row.try_get::<String>("", "aggregate_json")?)?;
    Ok(aggregate.session_rollup(session_id))
}

#[cfg(any(test, feature = "benchmarks"))]
async fn read_session_rollups(db: &impl ConnectionTrait) -> Result<Vec<SessionCostRollup>> {
    let rows = db
        .query_all_raw(statement(
            "SELECT session_id,aggregate_json FROM session_cost_rollups ORDER BY session_id",
            vec![],
        ))
        .await?;
    let mut rollups = Vec::new();
    for row in rows {
        if let Some(rollup) =
            decode_aggregate_rollup(&row, &row.try_get::<String>("", "session_id")?)?
        {
            rollups.push(rollup);
        }
    }
    Ok(rollups)
}

/// Committed cost query, using the same contribution selection as the writer.
pub(super) async fn query_costs(
    db: &impl ConnectionTrait,
    query: &pl_studio_statistics::CostQuery<'_>,
) -> Result<pl_studio_statistics::CostProjection> {
    use pl_studio_statistics::{CostGroup, CostGroupKey, CostProjection, CostQueryTotals};
    let revision = u64::try_from(projection_revision(db).await?)?;
    if query.time_range.is_none()
        && let Some(projection) = query_committed_costs(db, query, revision).await?
    {
        return Ok(projection);
    }
    let mut overall = CostQueryTotals::default();
    let mut groups = BTreeMap::<CostGroupKey, CostQueryTotals>::new();
    let mut health = pl_studio_statistics::StatisticsHealth::default();
    for agent in analysis_agents(db, query).await? {
        let (_, reducer) = agent_read::agent_cost_reducer(db, &agent).await?;
        let part = reducer.select_query(query);
        overall.add_selection(part.overall)?;
        health.statistics_gap |= part.health.statistics_gap;
        for (key, costs) in part.groups {
            let key = if agent.agent_id.is_empty() && matches!(key, CostGroupKey::Agent(_)) {
                CostGroupKey::Unattributed
            } else {
                key
            };
            groups.entry(key).or_default().add_selection(costs)?;
        }
    }
    let costs = overall.finish();
    let groups: Vec<_> = groups
        .into_iter()
        .map(|(key, costs)| CostGroup {
            key,
            costs: costs.finish(),
        })
        .collect();
    health.statistics_gap |= cost_gap(&costs) || groups.iter().any(|group| cost_gap(&group.costs));
    Ok(CostProjection {
        revision,
        costs,
        groups,
        health,
    })
}

async fn analysis_agents(
    db: &impl ConnectionTrait,
    query: &pl_studio_statistics::CostQuery<'_>,
) -> Result<Vec<CallAgentKey>> {
    use pl_studio_statistics::CostScope;
    let (sql, params) = match (query.scope, query.time_range.as_ref()) {
        (CostScope::Global, Some(time)) => (
            "SELECT COALESCE(session_id,root_thread_id) AS session_id, COALESCE(agent_id,'') AS agent_id
               FROM api_call_ledger WHERE effective_cost_at>=?1 AND effective_cost_at<?2
             UNION SELECT session_id,agent_id FROM acp_cost_reports
               WHERE CAST(json_extract(body,'$.observedAt') AS INTEGER)>=?1
                 AND CAST(json_extract(body,'$.observedAt') AS INTEGER)<?2
             UNION SELECT session_id,agent_id FROM acp_cost_reports WHERE rejection IS NOT NULL",
            vec![time.start.into(), time.end.into()],
        ),
        (CostScope::Agent(agent), _) => (
            "SELECT session_id,agent_id FROM agent_statistics WHERE session_id=? AND agent_id=?",
            vec![agent.session_id.as_str().into(), agent.agent_id.as_str().into()],
        ),
        (CostScope::Session(session), _) => (
            "SELECT session_id,agent_id FROM agent_statistics WHERE session_id=?",
            vec![session.as_str().into()],
        ),
        (CostScope::Global, None) => ("SELECT session_id,agent_id FROM agent_statistics", vec![]),
        (CostScope::Account(account), _) => (
            "SELECT COALESCE(session_id,root_thread_id) AS session_id, COALESCE(agent_id,'') AS agent_id
               FROM api_call_ledger WHERE effective_cost_account=?1
             UNION SELECT session_id,agent_id FROM acp_cost_reports WHERE account_id=?1",
            vec![account.into()],
        ),
    };
    db.query_all_raw(statement(
        &format!("{sql} ORDER BY session_id,agent_id"),
        params,
    ))
    .await?
    .iter()
    .map(|row| {
        Ok(CallAgentKey {
            session_id: row.try_get("", "session_id")?,
            agent_id: row.try_get("", "agent_id")?,
        })
    })
    .collect()
}

async fn query_committed_costs(
    db: &impl ConnectionTrait,
    query: &pl_studio_statistics::CostQuery<'_>,
    revision: u64,
) -> Result<Option<pl_studio_statistics::CostProjection>> {
    use pl_studio_statistics::{
        CostGroup, CostGroupBy, CostGroupKey, CostProjection, CostScope, StatisticsHealth,
    };

    let (sql, params) = match (query.scope, query.group_by) {
        (CostScope::Account(_), _)
        | (_, Some(CostGroupBy::Account | CostGroupBy::Model | CostGroupBy::UtcDay)) => {
            return Ok(None);
        }
        (CostScope::Agent(agent), _) => (
            "SELECT session_id,agent_id,cost_json AS aggregate_json FROM agent_statistics WHERE session_id=? AND agent_id=?",
            vec![
                agent.session_id.as_str().into(),
                agent.agent_id.as_str().into(),
            ],
        ),
        (CostScope::Session(session), Some(CostGroupBy::Agent)) => (
            "SELECT session_id,agent_id,cost_json AS aggregate_json FROM agent_statistics WHERE session_id=?",
            vec![session.as_str().into()],
        ),
        (CostScope::Global, Some(CostGroupBy::Agent)) => (
            "SELECT session_id,agent_id,cost_json AS aggregate_json FROM agent_statistics",
            vec![],
        ),
        (CostScope::Session(session), _) => (
            "SELECT session_id,NULL AS agent_id,aggregate_json FROM session_cost_rollups WHERE session_id=?",
            vec![session.as_str().into()],
        ),
        (CostScope::Global, _) => (
            "SELECT session_id,NULL AS agent_id,aggregate_json FROM session_cost_rollups",
            vec![],
        ),
    };
    let mut overall = pl_studio_statistics::CommittedCosts::default();
    let mut groups = BTreeMap::<CostGroupKey, pl_studio_statistics::CommittedCosts>::new();
    let rows = db.query_all_raw(statement(sql, params)).await?;
    tracing::debug!(
        operation = "committed_cost_query",
        material_rows = rows.len(),
        sql
    );
    for row in rows {
        let material: cost_material::GroupedCosts =
            serde_json::from_str(&row.try_get::<String>("", "aggregate_json")?)?;
        if material == Default::default() {
            continue;
        }
        overall.replace_aggregate(None, Some(&material.overall))?;
        match query.group_by {
            Some(CostGroupBy::Agent) => {
                let agent_id: String = row.try_get("", "agent_id")?;
                let key = if agent_id.is_empty() {
                    CostGroupKey::Unattributed
                } else {
                    CostGroupKey::Agent(pl_studio_statistics::AgentKey {
                        session_id: pl_protocol::SessionId::new(
                            row.try_get::<String>("", "session_id")?,
                        )?,
                        agent_id: pl_protocol::AgentId::new(agent_id)?,
                    })
                };
                groups
                    .entry(key)
                    .or_default()
                    .replace_aggregate(None, Some(&material.overall))?;
            }
            Some(CostGroupBy::Purpose) => {
                for (purpose, costs) in material.by_purpose {
                    let key = purpose.map_or(CostGroupKey::Unattributed, CostGroupKey::Purpose);
                    groups
                        .entry(key)
                        .or_default()
                        .replace_aggregate(None, Some(&costs))?;
                }
            }
            _ => {}
        }
    }
    let has_source_gap =
        overall.has_source_gap() || groups.values().any(|group| group.has_source_gap());
    let mut costs = overall.snapshot();
    let mut groups: BTreeMap<_, _> = groups
        .into_iter()
        .map(|(key, costs)| (key, costs.snapshot()))
        .collect();
    if query.include_report_details {
        for (agent, selected) in cost_material::read_report_details(db, query.scope).await? {
            append_report_details(&mut costs, &selected);
            let key = match query.group_by {
                Some(CostGroupBy::Agent) => CostGroupKey::Agent(pl_studio_statistics::AgentKey {
                    session_id: pl_protocol::SessionId::new(agent.session_id)?,
                    agent_id: pl_protocol::AgentId::new(agent.agent_id)?,
                }),
                Some(CostGroupBy::Purpose) => CostGroupKey::Unattributed,
                _ => continue,
            };
            if let Some(costs) = groups.get_mut(&key) {
                append_report_details(costs, &selected);
            }
        }
    }
    let health = StatisticsHealth {
        statistics_gap: has_source_gap || cost_gap(&costs) || groups.values().any(cost_gap),
        ..Default::default()
    };
    let groups = groups
        .into_iter()
        .map(|(key, costs)| CostGroup { key, costs })
        .collect();
    Ok(Some(CostProjection {
        revision,
        costs,
        groups,
        health,
    }))
}

fn append_report_details(costs: &mut CostSummary, details: &pl_studio_statistics::SelectedCosts) {
    costs
        .standard
        .coverage
        .session_reports
        .extend(details.standard.coverage.session_reports.iter().cloned());
    costs
        .actual
        .coverage
        .session_reports
        .extend(details.actual.coverage.session_reports.iter().cloned());
}

fn cost_gap(costs: &CostSummary) -> bool {
    [&costs.standard.coverage, &costs.actual.coverage]
        .into_iter()
        .any(|coverage| coverage.arithmetic_gap || coverage.record_conflict)
}

pub(super) async fn projection_revision(db: &impl ConnectionTrait) -> Result<i64> {
    Ok(db
        .query_one_raw(statement(
            "SELECT cost_projection_revision FROM calls_meta WHERE id=1",
            vec![],
        ))
        .await?
        .context("missing calls metadata")?
        .try_get("", "cost_projection_revision")?)
}

pub(super) async fn advance_projection_revision(db: &impl ConnectionTrait) -> Result<i64> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn session_cost_read_uses_one_primary_key_at_each_directory_size() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let calls = CallsStore::prepare(&directory.path().join("calls.sqlite")).await?;
        let db = &calls.writer.db;
        let target = "root-target";
        let mut aggregate = cost_material::GroupedCosts::default();
        aggregate.apply_terminal(
            &agent_read::legacy_unknown_terminal("fixture".into(), None, 100),
            false,
        )?;
        let rollup = aggregate
            .session_rollup(target)
            .context("fixture cost row")?;
        let revision = advance_projection_revision(db).await?;
        let target_stamp = u64::try_from(revision)?;
        cost_material::write_session_costs(db, target, &aggregate, revision).await?;
        let mut seeded = 1;
        for size in [10, 100, 1000, 5000] {
            let tx = db.begin().await?;
            for index in seeded..size {
                cost_material::write_session_costs(
                    &tx,
                    &format!("root-{index:04}"),
                    &aggregate,
                    projection_revision(&tx).await?,
                )
                .await?;
            }
            let expected_revision = u64::try_from(advance_projection_revision(&tx).await?)?;
            tx.commit().await?;
            seeded = size;
            let full_started = std::time::Instant::now();
            let full = calls.session_cost_rollups().await?;
            let full_elapsed = full_started.elapsed();
            assert_eq!(full.len(), size);
            use pl_studio_statistics::{CostGroupBy, CostQuery, CostScope};
            let session_id = pl_protocol::SessionId::new(target)?;
            let compact_started = std::time::Instant::now();
            let global = calls
                .read_cost_query(&CostQuery {
                    group_by: Some(CostGroupBy::Purpose),
                    ..Default::default()
                })
                .await?;
            let compact_elapsed = compact_started.elapsed();
            assert_eq!(
                global.costs.standard.coverage.unknown_records,
                u64::try_from(size)?
            );
            let keyed_started = std::time::Instant::now();
            let keyed = calls
                .read_cost_query(&CostQuery {
                    scope: CostScope::Session(&session_id),
                    ..Default::default()
                })
                .await?;
            assert_eq!(keyed.costs, rollup.costs);
            eprintln!(
                "committed CostQuery sessions={size} global_us={} keyed_us={}",
                compact_elapsed.as_micros(),
                keyed_started.elapsed().as_micros()
            );
            #[cfg(feature = "benchmarks")]
            let before = calls.observation().snapshot();
            let started = std::time::Instant::now();
            let read = calls
                .read_session_cost_rollup(Some(&pl_protocol::SessionId::new(target)?))
                .await?;
            let elapsed = started.elapsed();
            assert_eq!(read.ledger_clock, expected_revision);
            assert_eq!(read.scope_revision, target_stamp);
            let found = read.rollup;
            assert_eq!(found.as_ref(), Some(&rollup));
            assert!(!calls.has_session_cost_subscribers(&session_id));
            eprintln!(
                "root cost sample rows={size} full_us={} keyed_us={} full_bytes={} keyed_bytes={}",
                full_elapsed.as_micros(),
                elapsed.as_micros(),
                serde_json::to_vec(&full)?.len(),
                serde_json::to_vec(&found)?.len(),
            );
            #[cfg(feature = "benchmarks")]
            {
                let measures = calls.observation().snapshot().since(&before);
                assert_eq!(measures.counters["sql_summary_read"], 1);
                assert_eq!(measures.counters["sql_performance_summary_read"], 0);
            }
        }
        for size in [10, 100, 1000, 5000] {
            let ids = (0..size)
                .map(|index| pl_protocol::SessionId::new(format!("absent-{index:04}")))
                .collect::<Result<Vec<_>, _>>()?;
            let ids: Vec<_> = ids.iter().collect();
            #[cfg(feature = "benchmarks")]
            let before = calls.observation().snapshot();
            assert!(calls.read_session_cost_rollups(&ids).await?.is_empty());
            #[cfg(feature = "benchmarks")]
            assert_eq!(
                calls.observation().snapshot().since(&before).counters["sql_summary_read"],
                1
            );
        }
        db.execute_unprepared(
            "INSERT INTO session_cost_rollups(session_id, aggregate_json)
             VALUES ('unrelated-invalid', '{invalid unrelated row')",
        )
        .await?;
        assert_eq!(
            calls
                .read_session_cost_rollup(Some(&pl_protocol::SessionId::new(target)?))
                .await?
                .rollup,
            Some(rollup)
        );
        use pl_studio_statistics::{CostQuery, CostScope};
        let session = pl_protocol::SessionId::new(target)?;
        assert!(
            calls
                .read_cost_query(&CostQuery {
                    scope: CostScope::Session(&session),
                    ..Default::default()
                })
                .await
                .is_ok()
        );
        assert!(calls.read_cost_query(&CostQuery::default()).await.is_err());
        calls.close().await?;
        Ok(())
    }

    fn purpose(name: Option<&str>, costs: &[(&str, f64)]) -> PurposeUsageProjection {
        PurposeUsageProjection {
            purpose: name.map(str::to_owned),
            estimated_costs: costs
                .iter()
                .map(|(currency, amount)| LegacyCostAmount {
                    currency: (*currency).to_owned(),
                    amount: *amount,
                })
                .collect(),
        }
    }

    fn cost_rows(totals: &pl_studio_statistics::CostTotals) -> Vec<(&str, String)> {
        totals
            .amounts
            .iter()
            .map(|cost| {
                (
                    cost.currency.as_str(),
                    cost.known_amount.normalize().to_string(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn legacy_summary_and_cumulative_baseline_do_not_enter_either_dimension() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        schema::seed_version_for_test(&path, 13, "
            INSERT INTO call_usage_summary
                (root_thread_id,thread_id,session_id,agent_id,purpose,cost_currency,amount,has_unpriced_usage,revision)
             VALUES ('native-root-thread','native-thread','product-session','native-agent','main','USD',0.25,0,0);
            INSERT INTO acp_cost_state
                (session_id,agent_id,account_id,external_session_id,currency,baseline_amount,
                 reported_amount,attributed_amount,incomplete,instance_id,source_sequence,observed_at)
             VALUES ('product-session','adopted-agent','account','adopted-external','USD',0.2,0.35,0.15,1,'instance',1,100);
        ").await?;
        let store = CallsStore::prepare(&path).await?;
        assert!(store.session_cost_rollups().await?.is_empty());
        let row = store
            .writer
            .db
            .query_one_raw(statement(
                "SELECT amount FROM legacy_call_usage_summary WHERE thread_id='native-thread'",
                vec![],
            ))
            .await?
            .context("legacy diagnostic summary")?;
        assert_eq!(row.try_get::<f64>("", "amount")?, 0.25);
        let row = store.writer.db.query_one_raw(statement(
            "SELECT attributed_amount FROM legacy_acp_cost_state WHERE external_session_id='adopted-external'", vec![],
        )).await?.context("legacy ACP diagnostic")?;
        assert_eq!(row.try_get::<f64>("", "attributed_amount")?, 0.15);
        store.close().await
    }

    #[tokio::test]
    async fn rollups_preserve_ordered_costs_zeroes_and_unpriced_roots() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
        let empty = store
            .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("root-alpha")?))
            .await?
            .rollup;
        assert!(empty.is_none());

        let mut progress = store.subscribe_materials();
        for (root, thread, unpriced, purpose_costs) in [
            (
                "root-alpha",
                "alpha-priced-a",
                false,
                vec![
                    purpose(Some("final"), &[("USD", 4.0)]),
                    purpose(Some("analysis"), &[("USD", 1.25), ("EUR", 2.0)]),
                    purpose(None, &[("USD", 0.0)]),
                ],
            ),
            (
                "root-alpha",
                "alpha-priced-b",
                false,
                vec![purpose(Some("analysis"), &[("USD", 2.75)])],
            ),
            // This group sorts after all priced purposes. It must still mark the
            // root and every earlier priced purpose, without inventing its own cost.
            (
                "root-alpha",
                "alpha-unpriced",
                true,
                vec![purpose(Some("zz-unpriced"), &[])],
            ),
            (
                "root-beta",
                "beta-priced",
                false,
                vec![purpose(Some("analysis"), &[("USD", 11.0), ("EUR", 9.0)])],
            ),
            ("root-empty", "empty", false, vec![]),
            (
                "root-rounding",
                "rounding",
                false,
                vec![
                    purpose(Some("c"), &[("USD", 1.0)]),
                    purpose(Some("a"), &[("USD", 1e16)]),
                    purpose(Some("b"), &[("USD", 1.0)]),
                ],
            ),
            (
                "root-unpriced",
                "unpriced",
                true,
                vec![purpose(Some("unknown-price"), &[])],
            ),
            (
                "root-zero",
                "zero",
                false,
                vec![purpose(Some("free"), &[("USD", 0.0)])],
            ),
        ] {
            store.seed_fixture_usage(SessionUsageProjection {
                root_thread_id: root.into(),
                thread_id: thread.into(),
                revision: 1,
                has_unpriced_usage: unpriced,
                has_incomplete_usage: false,
                purpose_costs,
            })?;
        }
        let ticket = store.admitted_ticket();
        store.start().await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if progress.borrow_and_update().processed_ticket >= ticket {
                    return Ok::<_, anyhow::Error>(());
                }
                progress.changed().await?;
            }
        })
        .await??;
        assert!(progress.borrow().last_error.is_none());
        assert!(!progress.borrow().statistics_gap);

        let alpha = store
            .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("root-alpha")?))
            .await?;
        assert!(alpha.scope_revision > 0);
        let alpha = alpha.rollup.expect("alpha has a rollup");
        assert_eq!(
            cost_rows(&alpha.costs.standard),
            [("EUR", "2".into()), ("USD", "8".into())]
        );
        assert_eq!(alpha.costs.standard.coverage.unknown_records, 1);
        assert!(alpha.costs.actual.amounts.is_empty());
        assert_eq!(alpha.costs.actual.coverage.unknown_records, 6);
        let analysis = alpha
            .purpose_costs
            .iter()
            .find(|row| row.purpose.as_deref() == Some("analysis"))
            .unwrap();
        assert_eq!(
            cost_rows(&analysis.costs.standard),
            [("EUR", "2".into()), ("USD", "4".into())]
        );
        let unpriced = alpha
            .purpose_costs
            .iter()
            .find(|row| row.purpose.as_deref() == Some("zz-unpriced"))
            .unwrap();
        assert!(unpriced.costs.standard.amounts.is_empty());
        assert_eq!(
            unpriced
                .costs
                .standard
                .coverage
                .native_attempts
                .unknown_records,
            1
        );

        let rounding = store
            .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("root-rounding")?))
            .await?
            .rollup
            .unwrap();
        assert_eq!(
            cost_rows(&rounding.costs.standard),
            [("USD", "10000000000000002".into())]
        );
        assert_eq!(rounding.purpose_costs.len(), 3);
        let zero = store
            .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("root-zero")?))
            .await?
            .rollup
            .unwrap();
        assert_eq!(zero.costs.standard.coverage.zero_cost_records, 1);
        assert_eq!(
            zero.costs.standard.completeness,
            pl_studio_statistics::CostCompleteness::CompleteZero
        );
        assert!(zero.costs.actual.amounts.is_empty());
        assert_eq!(zero.costs.actual.coverage.unknown_records, 1);
        let unknown = store
            .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("root-unpriced")?))
            .await?
            .rollup
            .unwrap();
        assert_eq!(
            unknown.costs.standard.completeness,
            pl_studio_statistics::CostCompleteness::Unknown
        );
        assert_eq!(
            unknown.purpose_costs[0].purpose.as_deref(),
            Some("unknown-price")
        );
        assert_eq!(
            store
                .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("root-empty")?))
                .await?
                .rollup
                .unwrap()
                .costs
                .standard
                .coverage
                .unknown_records,
            1
        );
        // Explicit read filters select the same disjoint monetary scope as the materialized view.
        use pl_studio_statistics::{CostGroupBy, CostGroupKey, CostQuery, CostScope, SessionId};
        let global = store.read_cost_query(&CostQuery::default()).await?;
        assert!(global.revision > 0);
        assert!(global.costs.actual.amounts.is_empty());
        let session = SessionId::new("root-alpha")?;
        let query = CostQuery {
            scope: CostScope::Session(&session),
            group_by: Some(CostGroupBy::Account),
            ..Default::default()
        };
        let alpha_projection = store.read_cost_query(&query).await?;
        assert_eq!(alpha_projection.revision, global.revision);
        assert_eq!(alpha_projection.costs, alpha.costs);
        let [group] = alpha_projection.groups.as_slice() else {
            panic!("expected one proven account group");
        };
        assert_eq!(group.key, CostGroupKey::Account("fixture".into()));
        assert_eq!(group.costs, alpha.costs);

        let row = store
            .writer
            .db
            .query_one_raw(statement(
                "SELECT MAX(recorded_at) AS time FROM api_call_ledger",
                vec![],
            ))
            .await?
            .context("fixture settlement time")?;
        let latest: i64 = row.try_get("", "time")?;
        let excluded = store
            .read_cost_query(&CostQuery {
                time_range: Some(latest + 1..latest + 2),
                ..query
            })
            .await?;
        assert_eq!(excluded.costs, CostSummary::default());
        assert!(excluded.groups.is_empty());
        store.close().await
    }
}
