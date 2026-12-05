//! root/thread/purpose 维度的累计费用摘要。
//!
//! 新调用在账本事务内累加。版本字段仅由显式的旧库迁移消费。

use super::*;
use pl_studio_statistics::{CostSummary, Decimal};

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
const ALL_PURPOSES: &str = "";

/// Cold updates such as permanent deletion and identity backfill share one
/// commit stamp and write one rollup per affected session.
pub(super) async fn refresh_changed_sessions<'a>(
    db: &impl ConnectionTrait,
    agents: impl IntoIterator<Item = &'a CallAgentKey>,
    sessions: &BTreeSet<String>,
) -> Result<()> {
    if sessions.is_empty() {
        return Ok(());
    }
    advance_projection_revision(db).await?;
    for agent in agents {
        let (key, reducer) = agent_read::agent_cost_reducer(db, agent).await?;
        refresh_agent_material(db, agent, &key, &reducer).await?;
    }
    for session in sessions {
        refresh_session_rollup(db, session).await?;
    }
    Ok(())
}

pub(super) async fn finish_session_rollup(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    rollup: Option<&SessionCostRollup>,
) -> Result<()> {
    let has_other_agents = db
        .query_one_raw(statement(
            "SELECT 1 FROM call_usage_summary WHERE session_id=? AND agent_id<>? LIMIT 1",
            vec![
                agent.session_id.as_str().into(),
                agent.agent_id.as_str().into(),
            ],
        ))
        .await?
        .is_some();
    if has_other_agents {
        refresh_session_rollup(db, &agent.session_id).await
    } else {
        write_session_rollup(db, &agent.session_id, rollup).await
    }
}

/// Write the unchanged agent-granularity material and return its in-memory projection.
pub(super) async fn refresh_agent_material(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    key: &pl_studio_statistics::AgentKey,
    reducer: &pl_studio_statistics::CostReducer,
) -> Result<Option<SessionCostRollup>> {
    use pl_studio_statistics::{CostGroupBy, CostGroupKey, CostQuery, CostScope};
    let projection = reducer.query(&CostQuery {
        scope: CostScope::Agent(key),
        group_by: Some(CostGroupBy::Purpose),
        ..Default::default()
    });
    db.execute_raw(statement(
        "DELETE FROM call_usage_summary WHERE session_id=? AND agent_id=?",
        vec![
            agent.session_id.as_str().into(),
            agent.agent_id.as_str().into(),
        ],
    ))
    .await?;
    if projection.costs == CostSummary::default() && projection.groups.is_empty() {
        return Ok(None);
    }
    let mut rollup = SessionCostRollup {
        session_id: agent.session_id.clone(),
        ..Default::default()
    };
    let mut rows = Vec::new();
    rollup.highest_input_scale = highest_amount_scale(&projection.costs);
    summary_rows(&mut rows, agent, ALL_PURPOSES, &projection.costs)?;
    merge_summary(&mut rollup.costs, projection.costs);
    for group in projection.groups {
        let purpose = match group.key {
            CostGroupKey::Purpose(purpose) => Some(purpose),
            CostGroupKey::Unattributed => None,
            _ => bail!("unexpected grouping in Agent purpose projection"),
        };
        rollup.highest_input_scale = rollup
            .highest_input_scale
            .max(highest_amount_scale(&group.costs));
        summary_rows(
            &mut rows,
            agent,
            &serde_json::to_string(&purpose)?,
            &group.costs,
        )?;
        rollup.purpose_costs.push(PurposeCostRollup {
            purpose,
            costs: group.costs,
        });
    }
    rollup
        .purpose_costs
        .sort_unstable_by(|a, b| a.purpose.cmp(&b.purpose));
    write_summary(db, rows).await?;
    Ok(Some(rollup))
}

const SUMMARY_COLUMNS: usize = 10;
type SummaryRow = [Value; SUMMARY_COLUMNS];

fn summary_rows(
    rows: &mut Vec<SummaryRow>,
    agent: &CallAgentKey,
    purpose_key: &str,
    summary: &CostSummary,
) -> Result<()> {
    for (kind, totals) in [("standard", &summary.standard), ("actual", &summary.actual)] {
        let key = || {
            [
                agent.session_id.as_str().into(),
                agent.agent_id.as_str().into(),
                purpose_key.into(),
                kind.into(),
            ]
        };
        let [session, agent_id, purpose, kind_value] = key();
        rows.push([
            session,
            agent_id,
            purpose,
            kind_value,
            "".into(),
            Option::<String>::None.into(),
            Option::<String>::None.into(),
            Option::<String>::None.into(),
            serde_json::to_string(&totals.coverage)?.into(),
            serde_json::to_string(&totals.completeness)?.into(),
        ]);
        for amount in &totals.amounts {
            let [session, agent_id, purpose, kind_value] = key();
            rows.push([
                session,
                agent_id,
                purpose,
                kind_value,
                amount.currency.as_str().into(),
                amount.known_amount.normalize().to_string().into(),
                amount
                    .estimated_amount
                    .map(|d| d.normalize().to_string())
                    .into(),
                amount
                    .confirmed_amount
                    .map(|d| d.normalize().to_string())
                    .into(),
                Option::<String>::None.into(),
                Option::<String>::None.into(),
            ]);
        }
    }
    Ok(())
}

async fn write_summary(db: &impl ConnectionTrait, rows: Vec<SummaryRow>) -> Result<()> {
    // Stay within SQLite's historical 999-variable limit as well as modern builds.
    const ROWS_PER_INSERT: usize = 999 / SUMMARY_COLUMNS;
    let mut rows = rows.into_iter();
    while rows.len() != 0 {
        let count = rows.len().min(ROWS_PER_INSERT);
        let placeholders = std::iter::repeat_n("(?,?,?,?,?,?,?,?,?,?)", count)
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "INSERT INTO call_usage_summary(session_id,agent_id,purpose_key,cost_kind,currency,
                 known_decimal,estimated_decimal,confirmed_decimal,coverage_json,completeness_json)
             VALUES {placeholders}"
        );
        db.execute_raw(statement(
            &sql,
            rows.by_ref().take(count).flatten().collect(),
        ))
        .await?;
    }
    Ok(())
}

type SummaryMaterial = BTreeMap<(String, String, String), CostSummary>;

pub(super) async fn read_material(
    db: &impl ConnectionTrait,
    agent: Option<&CallAgentKey>,
) -> Result<SummaryMaterial> {
    match agent {
        Some(agent) => read_agent_material(db, agent).await,
        None => read_summary_rows(db, "", vec![]).await,
    }
}

pub(super) async fn read_agent_material(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<SummaryMaterial> {
    read_summary_rows(
        db,
        "WHERE session_id=? AND agent_id=?",
        vec![
            agent.session_id.as_str().into(),
            agent.agent_id.as_str().into(),
        ],
    )
    .await
}

async fn read_summary_rows(
    db: &impl ConnectionTrait,
    filter: &str,
    values: Vec<Value>,
) -> Result<SummaryMaterial> {
    use pl_studio_statistics::{Currency, CurrencyTotal, Decimal};

    let sql = format!(
        "SELECT session_id,agent_id,purpose_key,cost_kind,currency,known_decimal,estimated_decimal,
                confirmed_decimal,coverage_json,completeness_json
         FROM call_usage_summary {filter}
         ORDER BY session_id,agent_id,purpose_key,cost_kind,currency"
    );
    let mut material = SummaryMaterial::new();
    for row in db.query_all_raw(statement(&sql, values)).await? {
        let summary = material
            .entry((
                row.try_get("", "session_id")?,
                row.try_get("", "agent_id")?,
                row.try_get("", "purpose_key")?,
            ))
            .or_default();
        let totals = match row.try_get::<String>("", "cost_kind")?.as_str() {
            "standard" => &mut summary.standard,
            "actual" => &mut summary.actual,
            kind => bail!("invalid persisted cost kind {kind}"),
        };
        let currency: String = row.try_get("", "currency")?;
        if currency.is_empty() {
            totals.coverage = serde_json::from_str(&row.try_get::<String>("", "coverage_json")?)?;
            totals.completeness =
                serde_json::from_str(&row.try_get::<String>("", "completeness_json")?)?;
        } else {
            let estimated: Option<String> = row.try_get("", "estimated_decimal")?;
            let confirmed: Option<String> = row.try_get("", "confirmed_decimal")?;
            totals.amounts.push(CurrencyTotal {
                currency: Currency::new(currency)?,
                known_amount: Decimal::from_str_exact(
                    &row.try_get::<String>("", "known_decimal")?,
                )?,
                estimated_amount: estimated
                    .as_deref()
                    .map(Decimal::from_str_exact)
                    .transpose()?,
                confirmed_amount: confirmed
                    .as_deref()
                    .map(Decimal::from_str_exact)
                    .transpose()?,
            });
        }
    }
    Ok(material)
}

/// Rebuild only the affected session after changing or deleting its agent material.
pub(super) async fn refresh_session_rollup(
    db: &impl ConnectionTrait,
    session_id: &str,
) -> Result<()> {
    let material = read_summary_rows(db, "WHERE session_id=?", vec![session_id.into()]).await?;
    let mut rollup = (!material.is_empty()).then(|| SessionCostRollup {
        session_id: session_id.to_owned(),
        ..Default::default()
    });
    if let Some(rollup) = &mut rollup {
        for ((_, _, purpose_key), costs) in material {
            rollup.highest_input_scale =
                rollup.highest_input_scale.max(highest_amount_scale(&costs));
            if purpose_key == ALL_PURPOSES {
                merge_summary(&mut rollup.costs, costs);
                continue;
            }
            let purpose: Option<String> = serde_json::from_str(&purpose_key)?;
            match rollup
                .purpose_costs
                .binary_search_by(|group| group.purpose.cmp(&purpose))
            {
                Ok(index) => merge_summary(&mut rollup.purpose_costs[index].costs, costs),
                Err(index) => rollup
                    .purpose_costs
                    .insert(index, PurposeCostRollup { purpose, costs }),
            }
        }
    }
    write_session_rollup(db, session_id, rollup.as_ref()).await
}

async fn write_session_rollup(
    db: &impl ConnectionTrait,
    session_id: &str,
    rollup: Option<&SessionCostRollup>,
) -> Result<()> {
    // The caller has changed committed cost material. Account grouping can change
    // even if the serialized session totals and purposes stay identical.
    db.execute_raw(statement(
        "INSERT INTO session_cost_rollups(session_id,rollup_json,committed_revision)
         SELECT ?1,?2,cost_projection_revision FROM calls_meta WHERE id=1 AND
             (?2 <> 'null' OR EXISTS (SELECT 1 FROM session_cost_rollups WHERE session_id=?1))
         ON CONFLICT(session_id) DO UPDATE SET
             rollup_json=excluded.rollup_json, committed_revision=excluded.committed_revision",
        vec![session_id.into(), serde_json::to_string(&rollup)?.into()],
    ))
    .await?;
    Ok(())
}

pub(super) async fn backfill_session_rollups(db: &impl ConnectionTrait) -> Result<()> {
    for row in db
        .query_all_raw(statement(
            "SELECT DISTINCT session_id FROM call_usage_summary",
            vec![],
        ))
        .await?
    {
        refresh_session_rollup(db, &row.try_get::<String>("", "session_id")?).await?;
    }
    Ok(())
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
            "SELECT m.cost_projection_revision, r.committed_revision, r.rollup_json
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
                 SELECT r.session_id, r.committed_revision, r.rollup_json
                 FROM json_each(?1) ids
                 CROSS JOIN session_cost_rollups r ON r.session_id=ids.value
                 WHERE r.rollup_json <> 'null'
             )
             SELECT r.session_id, m.cost_projection_revision, r.committed_revision, r.rollup_json
             FROM calls_meta m LEFT JOIN matching r ON TRUE WHERE m.id=1",
            vec![serde_json::to_string(sessions)?.into()],
        ))
        .await?;
    ensure!(!rows.is_empty(), "missing calls metadata");
    let mut results = BTreeMap::new();
    for row in rows {
        if let Some(id) = row.try_get::<Option<String>>("", "session_id")? {
            results.insert(id, decode_session_rollup(&row));
        }
    }
    Ok(results)
}

fn decode_session_rollup(row: &sea_orm::QueryResult) -> Result<SessionCostRollupRead> {
    let rollup = match row.try_get::<Option<String>>("", "rollup_json")? {
        Some(json) => serde_json::from_str(&json)?,
        None => None,
    };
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

async fn read_session_rollups(db: &impl ConnectionTrait) -> Result<Vec<SessionCostRollup>> {
    db.query_all_raw(statement(
        "SELECT rollup_json FROM session_cost_rollups WHERE rollup_json <> 'null' ORDER BY session_id",
        vec![],
    ))
    .await?
    .into_iter()
    .map(|row| {
        Ok(serde_json::from_str(
            &row.try_get::<String>("", "rollup_json")?,
        )?)
    })
    .collect()
}

/// Committed cost query, using the same contribution selection as the writer.
pub(super) async fn query_costs(
    db: &impl ConnectionTrait,
    query: &pl_studio_statistics::CostQuery<'_>,
) -> Result<pl_studio_statistics::CostProjection> {
    use pl_studio_statistics::{CostGroup, CostGroupBy, CostGroupKey, CostProjection, CostScope};
    let revision = projection_revision(db).await?;
    let mut projection = CostProjection {
        revision: u64::try_from(revision)?,
        costs: CostSummary::default(),
        groups: Vec::new(),
        health: Default::default(),
    };
    let mut groups = BTreeMap::<CostGroupKey, CostSummary>::new();
    // The unfiltered global view can use the already selected material directly.
    if matches!(query.scope, CostScope::Global)
        && query.time_range.is_none()
        && matches!(query.group_by, None | Some(CostGroupBy::Purpose))
    {
        let mut highest_input_scale = 0;
        for rollup in read_session_rollups(db).await? {
            highest_input_scale = highest_input_scale.max(rollup.highest_input_scale);
            merge_summary(&mut projection.costs, rollup.costs);
            if query.group_by.is_some() {
                for group in rollup.purpose_costs {
                    let key = group
                        .purpose
                        .map_or(CostGroupKey::Unattributed, CostGroupKey::Purpose);
                    merge_summary(groups.entry(key).or_default(), group.costs);
                }
            }
        }
        // At Decimal's capacity, exact checked addition can be order-dependent:
        // two fractional Agent amounts can sum to an integer that fits even when
        // neither fraction can be added to the running total. Keep the original
        // Agent order only when the session projection cannot rule that out.
        if std::iter::once(&projection.costs)
            .chain(groups.values())
            .any(|summary| !can_regroup_exactly(summary, highest_input_scale))
        {
            projection.costs = CostSummary::default();
            groups.clear();
            for ((_, _, purpose), costs) in read_material(db, None).await? {
                if purpose == ALL_PURPOSES {
                    merge_summary(&mut projection.costs, costs);
                } else if query.group_by.is_some() {
                    let name: Option<String> = serde_json::from_str(&purpose)?;
                    let key = name.map_or(CostGroupKey::Unattributed, CostGroupKey::Purpose);
                    merge_summary(groups.entry(key).or_default(), costs);
                }
            }
        }
    } else {
        let (filter, params) = match query.scope {
            CostScope::Agent(agent) => (
                "AND session_id=? AND agent_id=?",
                vec![
                    agent.session_id.as_str().into(),
                    agent.agent_id.as_str().into(),
                ],
            ),
            CostScope::Session(session) => ("AND session_id=?", vec![session.as_str().into()]),
            CostScope::Global | CostScope::Account(_) => ("", vec![]),
        };
        for row in db
            .query_all_raw(statement(
                &format!(
                    "SELECT session_id,agent_id FROM call_usage_summary
                      WHERE purpose_key='' {filter} GROUP BY session_id,agent_id
                      ORDER BY session_id,agent_id"
                ),
                params,
            ))
            .await?
        {
            let session_id: String = row.try_get("", "session_id")?;
            let agent_id: String = row.try_get("", "agent_id")?;
            let unbound = agent_id.is_empty();
            let (_, reducer) = if unbound {
                agent_read::unbound_cost_reducer(db, &session_id).await?
            } else {
                agent_read::agent_cost_reducer(db, &CallAgentKey::new(session_id, agent_id)?)
                    .await?
            };
            let part = reducer.query(query);
            merge_summary(&mut projection.costs, part.costs);
            projection.health.statistics_gap |= part.health.statistics_gap;
            for group in part.groups {
                let key = if unbound && matches!(group.key, CostGroupKey::Agent(_)) {
                    CostGroupKey::Unattributed
                } else {
                    group.key
                };
                merge_summary(groups.entry(key).or_default(), group.costs);
            }
        }
    }
    projection.groups = groups
        .into_iter()
        .map(|(key, costs)| CostGroup { key, costs })
        .collect();
    Ok(projection)
}

fn all_amounts(summary: &CostSummary) -> impl Iterator<Item = Decimal> {
    [&summary.standard, &summary.actual]
        .into_iter()
        .flat_map(|totals| &totals.amounts)
        .flat_map(|amount| {
            [
                Some(amount.known_amount),
                amount.estimated_amount,
                amount.confirmed_amount,
            ]
            .into_iter()
            .flatten()
        })
        .map(|amount| amount.normalize())
}

fn highest_amount_scale(summary: &CostSummary) -> u32 {
    all_amounts(summary)
        .map(|amount| amount.scale())
        .max()
        .unwrap_or(0)
}

fn can_regroup_exactly(summary: &CostSummary, highest_input_scale: u32) -> bool {
    !summary.standard.coverage.arithmetic_gap
        && !summary.actual.coverage.arithmetic_gap
        // Inputs are non-negative. If even the final total fits at the finest
        // constituent scale, every prefix at that scale fits as well.
        && all_amounts(summary).all(|amount| {
            highest_input_scale.checked_sub(amount.scale())
                .and_then(|shift| 10_i128.checked_pow(shift))
                .and_then(|factor| amount.mantissa().checked_mul(factor))
                .is_some_and(|mantissa| mantissa <= Decimal::MAX.mantissa())
        })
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

fn merge_summary(
    target: &mut pl_studio_statistics::CostSummary,
    amount: pl_studio_statistics::CostSummary,
) {
    merge_totals(&mut target.standard, amount.standard);
    merge_totals(&mut target.actual, amount.actual);
}

fn merge_totals(
    target: &mut pl_studio_statistics::CostTotals,
    incoming: pl_studio_statistics::CostTotals,
) {
    use pl_model::model::checked_add_decimal;
    use pl_studio_statistics::{CostCompleteness, Decimal};

    fn add(a: Option<Decimal>, b: Option<Decimal>) -> Option<Option<Decimal>> {
        match (a, b) {
            (Some(a), Some(b)) => checked_add_decimal(a, b).map(Some),
            (a, b) => Some(a.or(b)),
        }
    }
    let previously = target.completeness;
    let next = incoming.completeness;
    let coverage = &mut target.coverage;
    for amount in incoming.amounts {
        match target
            .amounts
            .binary_search_by(|existing| existing.currency.cmp(&amount.currency))
        {
            Ok(index) => {
                let current = &mut target.amounts[index];
                match (
                    checked_add_decimal(current.known_amount, amount.known_amount),
                    add(current.estimated_amount, amount.estimated_amount),
                    add(current.confirmed_amount, amount.confirmed_amount),
                ) {
                    (Some(known), Some(estimated), Some(confirmed)) => {
                        current.known_amount = known;
                        current.estimated_amount = estimated;
                        current.confirmed_amount = confirmed;
                    }
                    _ => coverage.arithmetic_gap = true,
                }
            }
            Err(index) => target.amounts.insert(index, amount),
        }
    }
    let source = incoming.coverage;
    let mut gap = coverage.arithmetic_gap || source.arithmetic_gap;
    fn count(a: &mut u64, b: u64, gap: &mut bool) {
        if let Some(sum) = a.checked_add(b) {
            *a = sum;
        } else {
            *gap = true;
        }
    }
    count(
        &mut coverage.known_nonzero_records,
        source.known_nonzero_records,
        &mut gap,
    );
    count(
        &mut coverage.zero_cost_records,
        source.zero_cost_records,
        &mut gap,
    );
    count(
        &mut coverage.unknown_records,
        source.unknown_records,
        &mut gap,
    );
    for (target, source) in [
        (&mut coverage.native_attempts, source.native_attempts),
        (&mut coverage.acp_prompts, source.acp_prompts),
    ] {
        count(
            &mut target.known_nonzero_records,
            source.known_nonzero_records,
            &mut gap,
        );
        count(
            &mut target.zero_cost_records,
            source.zero_cost_records,
            &mut gap,
        );
        count(
            &mut target.unknown_records,
            source.unknown_records,
            &mut gap,
        );
        count(
            &mut target.estimated_records,
            source.estimated_records,
            &mut gap,
        );
        count(
            &mut target.confirmed_records,
            source.confirmed_records,
            &mut gap,
        );
        count(
            &mut target.covered_by_session_report,
            source.covered_by_session_report,
            &mut gap,
        );
    }
    coverage.session_reports.extend(source.session_reports);
    coverage.record_conflict |= source.record_conflict;
    coverage.arithmetic_gap = gap;
    use CostCompleteness::*;
    target.completeness = match (previously, next) {
        (Empty, status) | (status, Empty) if !gap => status,
        (Unknown | Empty, Unknown | Empty) => Unknown,
        _ if gap => Partial,
        (CompleteZero, CompleteZero) => CompleteZero,
        (Complete | CompleteZero, Complete | CompleteZero) => Complete,
        _ => Partial,
    };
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
        let rollup = SessionCostRollup {
            session_id: target.into(),
            ..Default::default()
        };
        let target_stamp = u64::try_from(advance_projection_revision(db).await?)?;
        write_session_rollup(db, target, Some(&rollup)).await?;
        let mut seeded = 1;
        for size in [10, 100, 1000, 5000] {
            let tx = db.begin().await?;
            for index in seeded..size {
                let row = SessionCostRollup {
                    session_id: format!("root-{index:04}"),
                    ..Default::default()
                };
                write_session_rollup(&tx, &row.session_id, Some(&row)).await?;
            }
            let expected_revision = u64::try_from(advance_projection_revision(&tx).await?)?;
            tx.commit().await?;
            seeded = size;
            let full_started = std::time::Instant::now();
            let full = calls.session_cost_rollups().await?;
            let full_elapsed = full_started.elapsed();
            assert_eq!(full.len(), size);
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
            assert_eq!(calls.session_cost_registration_count(), 0);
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
            "INSERT INTO session_cost_rollups(session_id, rollup_json)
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
