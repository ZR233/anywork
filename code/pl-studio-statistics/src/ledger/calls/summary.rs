//! root/thread/purpose 维度的累计费用摘要。
//!
//! 新调用在账本事务内累加。版本字段仅由显式的旧库迁移消费。

use super::*;
use crate::CostSummary;

pub(super) async fn session_material(
    db: &impl ConnectionTrait,
    session: &pl_protocol::SessionId,
) -> Result<crate::ledger::GroupedCosts> {
    cost_material::read_session_costs(db, session.as_str()).await
}

pub(super) async fn read_session_rollup(
    db: &impl ConnectionTrait,
    session: Option<&pl_protocol::SessionId>,
) -> Result<crate::ledger::SessionCostRollupRead> {
    let ledger_clock = u64::try_from(projection_revision(db).await?)?;
    let (scope_revision, rollup) = if let Some(session) = session {
        let revision = db
            .query_one_raw(statement(
                "SELECT revision FROM call_session_revisions WHERE session_id=?",
                vec![session.as_str().into()],
            ))
            .await?
            .map(|row| row.try_get::<i64>("", "revision"))
            .transpose()?
            .unwrap_or_default();
        (
            u64::try_from(revision)?,
            session_material(db, session)
                .await?
                .session_rollup(session.as_str()),
        )
    } else {
        (0, None)
    };
    Ok(crate::ledger::SessionCostRollupRead {
        ledger_clock,
        scope_revision,
        rollup,
    })
}

#[cfg(any(test, feature = "benchmarks", feature = "test-support"))]
pub(super) async fn read_session_rollups(
    db: &impl ConnectionTrait,
) -> Result<Vec<crate::ledger::SessionCostRollup>> {
    Ok(cost_material::read_committed_session_costs(db)
        .await?
        .into_iter()
        .filter_map(|(session, material)| material.session_rollup(&session))
        .collect())
}

/// 旧版本摘要的编码，用于验证或迁移已经保存的摘要。
#[cfg(any(test, feature = "test-support"))]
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
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PurposeUsageProjection {
    pub(crate) purpose: Option<String>,
    pub(crate) estimated_costs: Vec<LegacyCostAmount>,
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
        None => {
            analysis_agents(
                db,
                &crate::CostQuery {
                    scope: crate::CostScope::Global,
                    time_range: None,
                    group_by: None,
                    include_report_details: false,
                },
            )
            .await?
        }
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

/// Committed cost query, using the same contribution selection as the writer.
pub(super) async fn query_costs(
    db: &impl ConnectionTrait,
    query: &crate::CostQuery<'_>,
) -> Result<crate::CostProjection> {
    use crate::{CostGroup, CostGroupKey, CostProjection, CostQueryTotals};
    let revision = u64::try_from(projection_revision(db).await?)?;
    if query.time_range.is_none()
        && let Some(projection) = query_committed_costs(db, query, revision).await?
    {
        return Ok(projection);
    }
    let mut overall = CostQueryTotals::default();
    let mut groups = BTreeMap::<CostGroupKey, CostQueryTotals>::new();
    let mut health = crate::StatisticsHealth::default();
    for agent in analysis_agents(db, query).await? {
        let (_, reducer) = agent_read::agent_cost_reducer_for_query(db, &agent, query).await?;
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
    query: &crate::CostQuery<'_>,
) -> Result<Vec<CallAgentKey>> {
    use crate::CostScope;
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
            "SELECT session_id,agent_id FROM call_agent_revisions WHERE session_id=? AND agent_id=?",
            vec![agent.session_id.as_str().into(), agent.agent_id.as_str().into()],
        ),
        (CostScope::Session(session), _) => (
            "SELECT session_id,agent_id FROM call_agent_revisions WHERE session_id=?1
             UNION SELECT root_thread_id,'' FROM api_call_ledger
                   WHERE root_thread_id=?1 AND session_id IS NULL AND agent_id IS NULL",
            vec![session.as_str().into()],
        ),
        (CostScope::Global, None) => (
            "SELECT session_id,agent_id FROM call_agent_revisions
             UNION SELECT root_thread_id,'' FROM api_call_ledger WHERE session_id IS NULL AND agent_id IS NULL",
            vec![],
        ),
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
    query: &crate::CostQuery<'_>,
    revision: u64,
) -> Result<Option<crate::CostProjection>> {
    use crate::{
        CostGroup, CostGroupBy, CostGroupKey, CostProjection, CostScope, StatisticsHealth,
    };

    if matches!(query.scope, CostScope::Account(_))
        || matches!(
            query.group_by,
            Some(CostGroupBy::Account | CostGroupBy::Model | CostGroupBy::UtcDay)
        )
    {
        return Ok(None);
    }
    let mut overall = crate::CommittedCosts::default();
    let mut groups = BTreeMap::<CostGroupKey, crate::CommittedCosts>::new();
    if query.group_by != Some(CostGroupBy::Agent) {
        let material = match query.scope {
            CostScope::Global => cost_material::read_global_costs(db).await?,
            CostScope::Session(session) => session_material(db, session).await?,
            CostScope::Agent(agent) => {
                let key = CallAgentKey::new(agent.session_id.as_str(), agent.agent_id.as_str())?;
                cost_material::read_agent_costs(db, &key).await?
            }
            CostScope::Account(_) => unreachable!("account scope uses the attribution query"),
        };
        overall = material.overall;
        if query.group_by == Some(CostGroupBy::Purpose) {
            groups.extend(material.by_purpose.into_iter().map(|(purpose, costs)| {
                (
                    purpose.map_or(CostGroupKey::Unattributed, CostGroupKey::Purpose),
                    costs,
                )
            }));
        }
    } else {
        for agent in analysis_agents(db, query).await? {
            let material = cost_material::read_agent_costs(db, &agent).await?;
            if material == Default::default() {
                continue;
            }
            overall.replace_aggregate(None, Some(&material.overall))?;
            let key = if agent.agent_id.is_empty() {
                CostGroupKey::Unattributed
            } else {
                CostGroupKey::Agent(crate::AgentKey {
                    session_id: pl_protocol::SessionId::new(agent.session_id)?,
                    agent_id: pl_protocol::AgentId::new(agent.agent_id)?,
                })
            };
            groups
                .entry(key)
                .or_default()
                .replace_aggregate(None, Some(&material.overall))?;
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
                Some(CostGroupBy::Agent) => CostGroupKey::Agent(crate::AgentKey {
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

fn append_report_details(costs: &mut CostSummary, details: &crate::SelectedCosts) {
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

pub(super) use crate::ledger::{advance_projection_revision, projection_revision};

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn session_cost_read_isolates_unrelated_rows_and_preserves_scope_revision() -> Result<()>
    {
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
        use crate::{CostGroupBy, CostQuery, CostScope};
        let session = pl_protocol::SessionId::new(target)?;
        let other_revision = advance_projection_revision(db).await?;
        for (root, stamp) in [(target, revision), ("other", other_revision)] {
            db.execute_raw(statement(
                "INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,recorded_at,content_hash)
                 VALUES('native',?1,?1,?1,100,'fixture')",
                vec![root.into()],
            )).await?;
            db.execute_raw(statement(
                "INSERT INTO call_session_revisions VALUES(?,?)",
                vec![root.into(), stamp.into()],
            ))
            .await?;
        }
        let global = calls
            .read_cost_query(&CostQuery {
                group_by: Some(CostGroupBy::Purpose),
                ..Default::default()
            })
            .await?;
        assert_eq!(global.costs.standard.coverage.unknown_records, 2);
        let read = calls.read_session_cost_rollup(Some(&session)).await?;
        assert_eq!(read.ledger_clock, u64::try_from(other_revision)?);
        assert_eq!(read.scope_revision, target_stamp);
        assert_eq!(read.rollup.as_ref(), Some(&rollup));
        assert!(!calls.has_session_cost_subscribers(&session));
        db.execute_unprepared(
            "INSERT INTO call_agent_revisions VALUES ('unrelated-invalid','a',2);
             INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,
                                        recorded_at,content_hash,session_id,agent_id,observation_json)
             VALUES ('acp','invalid','unrelated-invalid','bad',100,'hash',
                     'unrelated-invalid','a',
                     '{\"unit\":\"acpPrompt\",\"costs\":{\"standard\":{\"value\":\"{invalid assessment\"}}}')",
        )
        .await.context("inject a malformed assessment without violating the generated ACP JSON indexes")?;
        assert_eq!(
            calls
                .read_session_cost_rollup(Some(&pl_protocol::SessionId::new(target)?))
                .await?
                .rollup,
            Some(rollup)
        );
        let keyed = calls
            .read_cost_query(&CostQuery {
                scope: CostScope::Session(&session),
                ..Default::default()
            })
            .await?;
        assert_eq!(keyed.costs, read.rollup.context("target rollup")?.costs);
        let error = calls
            .read_cost_query(&CostQuery::default())
            .await
            .err()
            .context("global cost read must surface the unrelated malformed assessment")?;
        assert!(error.is::<serde_json::Error>(), "{error:#}");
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

    fn cost_rows(totals: &crate::CostTotals) -> Vec<(&str, String)> {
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
            crate::CostCompleteness::CompleteZero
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
            crate::CostCompleteness::Unknown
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
        use crate::{CostGroupBy, CostGroupKey, CostQuery, CostScope, SessionId};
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
