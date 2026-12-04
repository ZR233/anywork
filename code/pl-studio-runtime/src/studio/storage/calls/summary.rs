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
const ALL_PURPOSES: &str = "";

/// Cold rebuild for paths that replace ledger history outside the batch writer.
pub(super) async fn refresh_agent_costs(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<()> {
    let (key, reducer) = agent_read::agent_cost_reducer(db, agent).await?;
    refresh_costs(db, agent, &key, &reducer).await?;
    // Thread deletion and identity backfill must invalidate the writer's seeds
    // in the same transaction as their ledger changes.
    advance_projection_revision(db).await?;
    Ok(())
}

pub(super) async fn refresh_unbound_costs(db: &impl ConnectionTrait, root: &str) -> Result<()> {
    let (key, reducer) = agent_read::unbound_cost_reducer(db, root).await?;
    let material_key = CallAgentKey {
        session_id: root.into(),
        agent_id: String::new(),
    };
    refresh_costs(db, &material_key, &key, &reducer).await
}

pub(super) async fn refresh_costs(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    key: &pl_studio_statistics::AgentKey,
    reducer: &pl_studio_statistics::CostReducer,
) -> Result<()> {
    use pl_studio_statistics::{CostGroupBy, CostGroupKey, CostQuery, CostScope};
    let projection = reducer.query(&CostQuery {
        scope: CostScope::Agent(key),
        group_by: Some(CostGroupBy::Purpose),
        ..Default::default()
    });
    db.execute_raw(statement(
        "DELETE FROM call_usage_summary WHERE session_id=? AND agent_id=?",
        vec![
            agent.session_id.clone().into(),
            agent.agent_id.clone().into(),
        ],
    ))
    .await?;
    if projection.costs == CostSummary::default() && projection.groups.is_empty() {
        return Ok(());
    }
    write_summary(db, agent, ALL_PURPOSES, projection.costs).await?;
    for group in projection.groups {
        let purpose = match group.key {
            CostGroupKey::Purpose(purpose) => Some(purpose),
            CostGroupKey::Unattributed => None,
            _ => bail!("unexpected grouping in Agent purpose projection"),
        };
        write_summary(db, agent, &serde_json::to_string(&purpose)?, group.costs).await?;
    }
    Ok(())
}

async fn write_summary(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    purpose_key: &str,
    summary: CostSummary,
) -> Result<()> {
    for (kind, totals) in [("standard", summary.standard), ("actual", summary.actual)] {
        let key = || {
            vec![
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
                purpose_key.into(),
                kind.into(),
            ]
        };
        db.execute_raw(statement(
            "INSERT INTO call_usage_summary(session_id,agent_id,purpose_key,cost_kind,currency,
                 coverage_json,completeness_json) VALUES(?,?,?,?,'',?,?)",
            [
                key(),
                vec![
                    serde_json::to_string(&totals.coverage)?.into(),
                    serde_json::to_string(&totals.completeness)?.into(),
                ],
            ]
            .concat(),
        ))
        .await?;
        for amount in totals.amounts {
            db.execute_raw(statement(
                "INSERT INTO call_usage_summary(session_id,agent_id,purpose_key,cost_kind,currency,
                     known_decimal,estimated_decimal,confirmed_decimal) VALUES(?,?,?,?,?,?,?,?)",
                [
                    key(),
                    vec![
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
                    ],
                ]
                .concat(),
            ))
            .await?;
        }
    }
    Ok(())
}

type SummaryMaterial = BTreeMap<(String, String, String), CostSummary>;

pub(super) async fn read_material(
    db: &impl ConnectionTrait,
    agent: Option<&CallAgentKey>,
) -> Result<SummaryMaterial> {
    use pl_studio_statistics::{Currency, CurrencyTotal, Decimal};

    let (filter, values) = agent.map_or(("", vec![]), |agent| {
        (
            "WHERE session_id=? AND agent_id=?",
            vec![
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
            ],
        )
    });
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

/// Read committed material only. Each row already selected the effective
/// contribution once; aggregating disjoint Agents never reads physical receipts.
pub(super) async fn read_rollups(
    db: &impl ConnectionTrait,
    _acp_members: &[CallAgentKey],
    #[cfg(feature = "benchmarks")] observation: &observation::Observation,
) -> Result<Vec<SessionCostRollup>> {
    #[cfg(feature = "benchmarks")]
    observation.increment(observation::Metric::SummaryReadSql);
    let mut sessions = BTreeMap::<String, SessionCostRollup>::new();
    for ((session_id, _, purpose_key), costs) in read_material(db, None).await? {
        let rollup = sessions
            .entry(session_id.clone())
            .or_insert_with(|| SessionCostRollup {
                root_thread_id: session_id,
                ..Default::default()
            });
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
    Ok(sessions.into_values().collect())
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
        for ((_, _, purpose), costs) in read_material(db, None).await? {
            if purpose == ALL_PURPOSES {
                merge_summary(&mut projection.costs, costs);
            } else if query.group_by.is_some() {
                let name: Option<String> = serde_json::from_str(&purpose)?;
                let key = name.map_or(CostGroupKey::Unattributed, CostGroupKey::Purpose);
                merge_summary(groups.entry(key).or_default(), costs);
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
            .read_statistics(
                StatisticsReadRequest {
                    costs: true,
                    performance: false,
                },
                &[],
            )
            .await?;
        assert!(empty.costs.expect("costs requested").is_empty());
        assert!(empty.history.is_none());
        assert!(empty.summary.is_none());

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

        let read = store
            .read_statistics(
                StatisticsReadRequest {
                    costs: true,
                    performance: false,
                },
                &[],
            )
            .await?;
        let roots = read.costs.expect("costs requested");
        let by_root = |key| roots.iter().find(|row| row.root_thread_id == key).unwrap();
        let alpha = by_root("root-alpha");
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

        let rounding = by_root("root-rounding");
        assert_eq!(
            cost_rows(&rounding.costs.standard),
            [("USD", "10000000000000002".into())]
        );
        assert_eq!(rounding.purpose_costs.len(), 3);
        let zero = by_root("root-zero");
        assert_eq!(zero.costs.standard.coverage.zero_cost_records, 1);
        assert_eq!(
            zero.costs.standard.completeness,
            pl_studio_statistics::CostCompleteness::CompleteZero
        );
        assert!(zero.costs.actual.amounts.is_empty());
        assert_eq!(zero.costs.actual.coverage.unknown_records, 1);
        let unknown = by_root("root-unpriced");
        assert_eq!(
            unknown.costs.standard.completeness,
            pl_studio_statistics::CostCompleteness::Unknown
        );
        assert_eq!(
            unknown.purpose_costs[0].purpose.as_deref(),
            Some("unknown-price")
        );
        assert_eq!(
            by_root("root-empty")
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
