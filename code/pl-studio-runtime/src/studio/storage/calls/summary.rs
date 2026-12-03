//! root/thread/purpose 维度的累计费用摘要。
//!
//! 新调用在账本事务内累加。版本字段仅由显式的旧库迁移消费。

use super::*;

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
    pub(crate) estimated_costs: Vec<RuntimeCostAmount>,
}

/// 无费用仅标记未定价用量的行的占位币种；真实币种不会为空。
const UNPRICED_CURRENCY: &str = "";

/// 迁移时先把旧 `model_calls` 的累计费用保全为摘要（revision 0）。
pub(super) async fn migrate_from_legacy(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_raw(statement(
        "INSERT INTO call_usage_summary(
            root_thread_id,thread_id,purpose,cost_currency,amount,has_unpriced_usage,revision)
         SELECT root_thread_id,thread_id,COALESCE(purpose,''),cost_currency,
                SUM(cost_amount),MAX(has_unpriced_usage),0
         FROM model_calls
         WHERE terminal=1 AND root_thread_id IS NOT NULL
           AND cost_currency IS NOT NULL AND cost_amount IS NOT NULL
         GROUP BY root_thread_id,thread_id,COALESCE(purpose,''),cost_currency
         ON CONFLICT(root_thread_id,thread_id,purpose,cost_currency) DO UPDATE SET
            amount=excluded.amount,
            has_unpriced_usage=MAX(call_usage_summary.has_unpriced_usage,excluded.has_unpriced_usage)",
        vec![],
    ))
    .await?;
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

/// Applies the monetary contribution of a newly inserted ledger row in the same transaction.
///
/// 身份只补 `NULL`：该 thread 的归属已由 [`super::identity::ensure_thread_owner`] 校验，
/// 因此不会在这里把一个 Agent 的累计写给另一个 Agent。
pub(super) async fn add_billing(
    db: &DatabaseTransaction,
    root: &str,
    record: &CallLogRecord,
    identity: Option<&CallIdentity>,
) -> Result<()> {
    let (currency, amount) = match &record.cost {
        Some(cost) => {
            ensure!(
                !cost.currency.is_empty() && cost.amount.is_finite() && cost.amount >= 0.0,
                "invalid cost for inference {}",
                record.call_id
            );
            (cost.currency.as_str(), cost.amount)
        }
        None => (UNPRICED_CURRENCY, 0.0),
    };
    let incomplete = record.usage_status != Some(any_agent::usage::UsageStatus::Reported)
        || record.usage_is_terminal == Some(false);
    db.execute_raw(statement(
        "INSERT INTO call_usage_summary(
            root_thread_id,thread_id,purpose,cost_currency,amount,has_unpriced_usage,
            has_incomplete_usage,revision,legacy_import_eligible,session_id,agent_id)
         VALUES(?,?,?,?,?,?,?,0,0,?,?)
         ON CONFLICT(root_thread_id,thread_id,purpose,cost_currency) DO UPDATE SET
            amount=call_usage_summary.amount+excluded.amount,
            has_unpriced_usage=MAX(call_usage_summary.has_unpriced_usage,excluded.has_unpriced_usage),
            has_incomplete_usage=MAX(call_usage_summary.has_incomplete_usage,excluded.has_incomplete_usage),
            session_id=COALESCE(call_usage_summary.session_id,excluded.session_id),
            agent_id=COALESCE(call_usage_summary.agent_id,excluded.agent_id)",
        vec![
            root.into(),
            record.thread_id.clone().into(),
            record.purpose.as_deref().unwrap_or_default().into(),
            currency.into(),
            amount.into(),
            (record.has_unpriced_usage as i32).into(),
            (incomplete as i32).into(),
            identity.map(|identity| identity.agent.session_id.clone()).into(),
            identity.map(|identity| identity.agent.agent_id.clone()).into(),
        ],
    )).await?;
    Ok(())
}

/// 按 root/purpose 聚合调用库的累计摘要。
pub(super) async fn read_rollups(
    db: &impl ConnectionTrait,
    acp_members: &[CallAgentKey],
    #[cfg(feature = "benchmarks")] observation: &observation::Observation,
) -> Result<Vec<SessionCostRollup>> {
    let mut rollups: Vec<SessionCostRollup> = Vec::new();
    #[cfg(feature = "benchmarks")]
    observation.increment(observation::Metric::SummaryReadSql);
    let rows = db
        .query_all_raw(statement(
            "SELECT COALESCE(session_id,root_thread_id) AS session_key,purpose,cost_currency,SUM(amount) AS amount,
                    MAX(has_unpriced_usage) AS unpriced,MAX(has_incomplete_usage) AS incomplete
             FROM call_usage_summary
             GROUP BY session_key,purpose,cost_currency
             ORDER BY session_key,purpose,cost_currency",
            vec![],
        ))
        .await?;
    for row in rows {
        let root_thread_id: String = row.try_get("", "session_key")?;
        // SQL keeps each root/purpose contiguous. Append instead of constructing
        // another pair of keyed maps or searching all preceding roots.
        if rollups
            .last()
            .is_none_or(|rollup| rollup.root_thread_id != root_thread_id)
        {
            rollups.push(SessionCostRollup {
                root_thread_id,
                ..Default::default()
            });
        }
        let rollup = rollups.last_mut().expect("root group started");
        rollup.has_unpriced_usage |= row.try_get::<i64>("", "unpriced")? != 0;
        rollup.has_incomplete_usage |= row.try_get::<i64>("", "incomplete")? != 0;
        let currency: String = row.try_get("", "cost_currency")?;
        // Empty-currency groups still establish their root and its unpriced flag.
        // They are provenance placeholders, not zero-valued monetary contributions.
        if currency == UNPRICED_CURRENCY {
            continue;
        }
        let purpose_raw: String = row.try_get("", "purpose")?;
        let purpose = (!purpose_raw.is_empty()).then_some(purpose_raw);
        let cost = RuntimeCostAmount {
            currency,
            amount: row.try_get("", "amount")?,
        };
        // Preserve the previous purpose/currency accumulation order for f64 totals.
        merge_costs(&mut rollup.estimated_costs, std::slice::from_ref(&cost));
        if rollup
            .purpose_costs
            .last()
            .is_none_or(|entry| entry.purpose != purpose)
        {
            rollup.purpose_costs.push(PurposeCostRollup {
                purpose,
                ..Default::default()
            });
        }
        rollup
            .purpose_costs
            .last_mut()
            .expect("purpose group started")
            .estimated_costs
            .push(cost);
    }
    for rollup in &mut rollups {
        for entry in &mut rollup.purpose_costs {
            entry.has_unpriced_usage = rollup.has_unpriced_usage;
        }
        if rollup.purpose_costs.is_empty()
            && (!rollup.estimated_costs.is_empty() || rollup.has_unpriced_usage)
        {
            rollup.purpose_costs.push(PurposeCostRollup {
                purpose: None,
                estimated_costs: rollup.estimated_costs.clone(),
                has_unpriced_usage: rollup.has_unpriced_usage,
            });
        }
    }
    if !acp_members.is_empty() {
        merge_acp_costs(db, acp_members, &mut rollups).await?;
    }
    Ok(rollups)
}

// Read the exact directory members by the existing composite indexes. A member
// without a report is incomplete only once it has an admitted, committed prompt.
async fn merge_acp_costs(
    db: &impl ConnectionTrait,
    members: &[CallAgentKey],
    rollups: &mut Vec<SessionCostRollup>,
) -> Result<()> {
    let pairs = members
        .iter()
        .map(|member| (&member.session_id, &member.agent_id))
        .collect::<Vec<_>>();
    let rows = db
        .query_all_raw(statement(
            "WITH members(session_id,agent_id) AS (
                 SELECT value->>0,value->>1 FROM json_each(?)
             )
             SELECT m.session_id,c.currency,SUM(c.attributed_amount) AS amount,
                    MAX(c.incomplete) AS incomplete
             FROM members m CROSS JOIN acp_cost_state c
                  ON c.session_id=m.session_id AND c.agent_id=m.agent_id
             GROUP BY m.session_id,c.currency
             UNION ALL
             SELECT DISTINCT m.session_id,NULL,NULL,1 FROM members m
             WHERE NOT EXISTS (SELECT 1 FROM acp_cost_state c
                               WHERE c.session_id=m.session_id AND c.agent_id=m.agent_id)
               AND EXISTS (SELECT 1 FROM api_call_ledger l WHERE l.kind='acp'
                           AND l.session_id=m.session_id AND l.agent_id=m.agent_id)
             ORDER BY 1,2",
            vec![serde_json::to_string(&pairs)?.into()],
        ))
        .await?;
    let mut by_session = std::mem::take(rollups)
        .into_iter()
        .map(|rollup| (rollup.root_thread_id.clone(), rollup))
        .collect::<std::collections::BTreeMap<_, _>>();
    for row in rows {
        let session_id: String = row.try_get("", "session_id")?;
        let rollup = by_session
            .entry(session_id.clone())
            .or_insert_with(|| SessionCostRollup {
                root_thread_id: session_id,
                ..Default::default()
            });
        rollup.has_incomplete_usage |= row.try_get::<i64>("", "incomplete")? != 0;
        if let Some(currency) = row.try_get::<Option<String>>("", "currency")? {
            if rollup.known_attributed_costs.is_empty() {
                rollup
                    .known_attributed_costs
                    .clone_from(&rollup.estimated_costs);
            }
            let amount: f64 = row.try_get("", "amount")?;
            let previous = rollup
                .known_attributed_costs
                .iter()
                .find(|item| item.currency == currency)
                .map_or(0.0, |item| item.amount);
            ensure!(
                (previous + amount).is_finite(),
                "session attributed cost rollup overflowed"
            );
            merge_costs(
                &mut rollup.known_attributed_costs,
                &[RuntimeCostAmount { currency, amount }],
            );
        }
    }
    *rollups = by_session.into_values().collect();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn purpose(name: Option<&str>, costs: &[(&str, f64)]) -> PurposeUsageProjection {
        PurposeUsageProjection {
            purpose: name.map(str::to_owned),
            estimated_costs: costs
                .iter()
                .map(|(currency, amount)| RuntimeCostAmount {
                    currency: (*currency).to_owned(),
                    amount: *amount,
                })
                .collect(),
        }
    }

    fn cost_rows(costs: &[RuntimeCostAmount]) -> Vec<(&str, f64)> {
        costs
            .iter()
            .map(|cost| (cost.currency.as_str(), cost.amount))
            .collect()
    }

    #[tokio::test]
    async fn rollups_use_member_identity_and_exclude_peer_baselines() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
        store.writer.db.execute_unprepared(
            "INSERT INTO call_usage_summary
                (root_thread_id,thread_id,session_id,agent_id,purpose,cost_currency,amount,has_unpriced_usage,revision)
             VALUES ('native-root-thread','native-thread','product-session','native-agent','main','USD',0.25,0,0);
             INSERT INTO acp_cost_state
                (session_id,agent_id,account_id,external_session_id,currency,baseline_amount,
                 reported_amount,attributed_amount,incomplete,instance_id,source_sequence,observed_at)
             VALUES ('product-session','adopted-agent','account','adopted-external','USD',0.2,0.35,0.15,1,'instance',1,100),
                    ('product-session','fresh-agent','account','fresh-external','EUR',0,0.5,0.5,0,'instance',1,100),
                    ('product-session','non-member','account','other-external','USD',0,80,80,0,'instance',1,100);
             INSERT INTO api_call_ledger
                (kind,inference_id,root_thread_id,thread_id,recorded_at,content_hash,
                 session_id,agent_id,instance_id,observation_json)
             VALUES ('acp','prompt-1','no-cost-thread','no-cost-thread',100,'hash',
                     'no-cost-session','no-cost-agent','instance','{}');",
        ).await?;
        let members = [
            ("product-session", "adopted-agent"),
            ("product-session", "fresh-agent"),
            ("no-cost-session", "no-cost-agent"),
        ]
        .map(|(session, agent)| CallAgentKey {
            session_id: session.into(),
            agent_id: agent.into(),
        });
        let material = store
            .read_statistics(
                StatisticsReadRequest {
                    costs: true,
                    performance: false,
                },
                &members,
            )
            .await?;
        let rollups = material.costs.expect("requested cost material");
        assert_eq!(rollups.len(), 2);
        let unknown = &rollups[0];
        assert_eq!(unknown.root_thread_id, "no-cost-session");
        assert!(unknown.has_incomplete_usage);
        assert!(unknown.known_attributed_costs.is_empty());
        let known = &rollups[1];
        assert_eq!(known.root_thread_id, "product-session");
        assert!(known.has_incomplete_usage);
        assert_eq!(cost_rows(&known.estimated_costs), [("USD", 0.25)]);
        assert_eq!(
            cost_rows(&known.known_attributed_costs),
            [("EUR", 0.5), ("USD", 0.4)]
        );
        Ok(())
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
        assert_eq!(
            roots
                .iter()
                .map(|root| (root.root_thread_id.as_str(), root.has_unpriced_usage))
                .collect::<Vec<_>>(),
            [
                ("root-alpha", true),
                ("root-beta", false),
                ("root-empty", false),
                ("root-rounding", false),
                ("root-unpriced", true),
                ("root-zero", false),
            ]
        );
        assert_eq!(
            cost_rows(&roots[0].estimated_costs),
            [("EUR", 2.0), ("USD", 8.0)]
        );
        assert_eq!(
            roots[0]
                .purpose_costs
                .iter()
                .map(|entry| (
                    entry.purpose.as_deref(),
                    cost_rows(&entry.estimated_costs),
                    entry.has_unpriced_usage,
                ))
                .collect::<Vec<_>>(),
            vec![
                (None, vec![("USD", 0.0)], true),
                (Some("analysis"), vec![("EUR", 2.0), ("USD", 4.0)], true),
                (Some("final"), vec![("USD", 4.0)], true),
            ]
        );
        assert_eq!(
            cost_rows(&roots[1].estimated_costs),
            [("EUR", 9.0), ("USD", 11.0)]
        );
        assert_eq!(roots[1].purpose_costs.len(), 1);
        assert_eq!(
            roots[1].purpose_costs[0].purpose.as_deref(),
            Some("analysis")
        );
        assert_eq!(
            cost_rows(&roots[1].purpose_costs[0].estimated_costs),
            [("EUR", 9.0), ("USD", 11.0)]
        );
        assert!(!roots[1].purpose_costs[0].has_unpriced_usage);
        assert!(roots[2].estimated_costs.is_empty());
        assert!(
            roots[2].purpose_costs.is_empty(),
            "an unflagged placeholder has no fallback purpose"
        );
        // Keep the previous left-to-right purpose order: (1e16 + 1) + 1 is 1e16,
        // not the 1e16 + 2 obtained by accumulating the smaller purposes first.
        assert_eq!(cost_rows(&roots[3].estimated_costs), [("USD", 1e16)]);
        assert_eq!(
            roots[3]
                .purpose_costs
                .iter()
                .map(|entry| (entry.purpose.as_deref(), cost_rows(&entry.estimated_costs),))
                .collect::<Vec<_>>(),
            vec![
                (Some("a"), vec![("USD", 1e16)]),
                (Some("b"), vec![("USD", 1.0)]),
                (Some("c"), vec![("USD", 1.0)]),
            ]
        );
        assert!(roots[4].estimated_costs.is_empty());
        assert_eq!(roots[4].purpose_costs.len(), 1);
        assert_eq!(roots[4].purpose_costs[0].purpose, None);
        assert!(roots[4].purpose_costs[0].estimated_costs.is_empty());
        assert!(roots[4].purpose_costs[0].has_unpriced_usage);
        assert_eq!(cost_rows(&roots[5].estimated_costs), [("USD", 0.0)]);
        assert_eq!(roots[5].purpose_costs.len(), 1);
        assert_eq!(roots[5].purpose_costs[0].purpose.as_deref(), Some("free"));
        assert_eq!(
            cost_rows(&roots[5].purpose_costs[0].estimated_costs),
            [("USD", 0.0)]
        );
        assert!(!roots[5].purpose_costs[0].has_unpriced_usage);
        store.close().await?;
        Ok(())
    }
}
