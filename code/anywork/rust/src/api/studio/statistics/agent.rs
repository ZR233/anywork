//! Per-agent statistics read-only query entrance. Live observation goes exclusively through
//! `open_observation(BridgeObservationRequest::AgentStatistics(..))`.

use super::convert::{bridge_agent_history, bridge_agent_snapshot, history_query};
use super::types::agent::{
    BridgeAgentKey, BridgeAgentStatisticsPage, BridgeAgentStatisticsSnapshot, BridgeHistoryCursor,
    BridgeUsageField,
};
use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::types::BridgeError;
use crate::api::studio::types::cost::BridgeCostSummary;
use pl_studio_runtime::StudioRuntime;

/// 按 Agent 的统计快照：已提交材料加可选的最新实时观测，同版本发布。
///
/// 未知 Agent 返回 `NotFound`；存在但无数据返回空快照（未知用量/费用，不伪造零消耗）。
/// 冷查询不激活 Agent、不启动进程。
pub async fn query_agent_statistics(
    agent: BridgeAgentKey,
) -> Result<BridgeAgentStatisticsSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    query_agent_statistics_on(&bridge.studio, agent).await
}

pub(crate) async fn query_agent_statistics_on(
    runtime: &StudioRuntime,
    agent: BridgeAgentKey,
) -> Result<BridgeAgentStatisticsSnapshot, BridgeError> {
    let snapshot = runtime.statistics().query_agent(agent.try_into()?).await?;
    Ok(bridge_agent_snapshot(&snapshot))
}

/// 只读已保存的费用事实，按币种分组；不访问供应商、不按当前价目表重算。
pub async fn query_agent_cost(agent: BridgeAgentKey) -> Result<BridgeCostSummary, BridgeError> {
    let bridge = active_bridge().await?;
    query_agent_cost_on(&bridge.studio, agent).await
}

pub(crate) async fn query_agent_cost_on(
    runtime: &StudioRuntime,
    agent: BridgeAgentKey,
) -> Result<BridgeCostSummary, BridgeError> {
    let cost = runtime
        .statistics()
        .query_agent_cost(agent.try_into()?)
        .await?;
    Ok((&cost).into())
}

/// 按 Agent 的 keyset 历史页：最新在前，`cursor` 为上一页最后一条，`limit` 默认 64、上限 128。
/// 可选 `missing_only` 与 `field` 直接在账本键序上筛选存在缺失/非法/非终态诊断的调用记录。
pub async fn query_agent_statistics_history(
    agent: BridgeAgentKey,
    cursor: Option<BridgeHistoryCursor>,
    limit: Option<u32>,
    missing_only: bool,
    field: Option<BridgeUsageField>,
) -> Result<BridgeAgentStatisticsPage, BridgeError> {
    let bridge = active_bridge().await?;
    query_agent_statistics_history_on(&bridge.studio, agent, cursor, limit, missing_only, field)
        .await
}

pub(crate) async fn query_agent_statistics_history_on(
    runtime: &StudioRuntime,
    agent: BridgeAgentKey,
    cursor: Option<BridgeHistoryCursor>,
    limit: Option<u32>,
    missing_only: bool,
    field: Option<BridgeUsageField>,
) -> Result<BridgeAgentStatisticsPage, BridgeError> {
    let query = history_query(cursor, limit, missing_only, field)?;
    let page = runtime
        .statistics()
        .query_agent_history(agent.try_into()?, query)
        .await?;
    Ok(bridge_agent_history(&page))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::studio::observation::factory::BridgeObservationFactory;
    use crate::api::studio::observation::factory::tests::Environment;
    use crate::api::studio::observation::types::{
        BridgeObservationFrame, BridgeObservationRequest, BridgeObservationValue,
    };
    use crate::api::studio::statistics::types::agent::{
        BridgeStatisticsEvidence, BridgeStatisticsRecordKind, BridgeStatisticsSource,
        BridgeStatisticsUnit,
    };
    use crate::api::studio::types::BridgeErrorCode;
    use anyhow::{Context, Result, ensure};
    use pl_lifecycle::ScopeOwner;
    use std::time::Duration;

    async fn root_agent(env: &Environment) -> Result<BridgeAgentKey> {
        let metadata = env.runtime.observe_thread(env.thread_id.clone())?;
        let frame = metadata.next().await;
        metadata.close().await?;
        let row = frame?
            .and_then(|frame| frame.row)
            .context("fixture root is missing from the thread directory")?;
        Ok(BridgeAgentKey {
            session_id: row.session_id,
            agent_id: row.agent_id,
        })
    }

    #[tokio::test]
    async fn agent_queries_return_the_runtime_statistics_and_reject_unknown_identities()
    -> Result<()> {
        let env = Environment::new().await?;
        let result = async {
            let agent = root_agent(&env).await?;
            let snapshot = query_agent_statistics_on(&env.runtime, agent.clone()).await?;
            ensure!(snapshot.agent == agent);
            ensure!(!snapshot.owner_epoch.is_empty());
            let succeeded = snapshot.totals.native_api_attempts.succeeded;
            ensure!(
                succeeded >= 1,
                "the completed fixture turn left no native attempt"
            );
            let completed = snapshot
                .last_completed
                .as_ref()
                .context("the completed turn left no terminal")?;
            ensure!(completed.unit == BridgeStatisticsUnit::ApiAttempt);
            ensure!(completed.source == BridgeStatisticsSource::NativeApi);
            ensure!(completed.evidence == BridgeStatisticsEvidence::Measured);

            let cost = query_agent_cost_on(&env.runtime, agent.clone()).await?;
            ensure!(cost.standard.coverage.native_attempts.unknown_records <= succeeded);

            use super::super::costs::{
                BridgeCostGroupBy, BridgeCostScope, BridgeCostTimeRange, query_usage_costs_on,
            };
            use crate::api::studio::types::cost::BridgeCostGroupKey;
            let read_costs = |start_utc, end_utc| {
                query_usage_costs_on(
                    &env.runtime,
                    BridgeCostScope::Agent {
                        agent: agent.clone(),
                    },
                    Some(BridgeCostTimeRange { start_utc, end_utc }),
                    Some(BridgeCostGroupBy::Agent),
                )
            };
            let completed_at = completed.completed_at;
            let included = read_costs(completed_at, completed_at + 1).await?;
            assert_eq!(included.groups.len(), 1);
            assert_eq!(
                included.groups[0].key,
                BridgeCostGroupKey::Agent {
                    agent: agent.clone()
                }
            );
            assert_eq!(included.groups[0].costs, included.costs);
            let excluded = read_costs(completed_at - 60, completed_at).await?;
            assert!(excluded.groups.is_empty());
            let invalid = read_costs(completed_at, completed_at).await.unwrap_err();
            assert_eq!(invalid.code, BridgeErrorCode::InvalidArgument);

            // keyset 分页：limit 1 逐页读完，页与页之间无重复；满页总带下一游标，游标之后
            // 没有记录时以空页结束。
            let mut cursor = None;
            let mut seen = std::collections::BTreeSet::new();
            loop {
                let page = query_agent_statistics_history_on(
                    &env.runtime,
                    agent.clone(),
                    cursor.clone(),
                    Some(1),
                    false,
                    None,
                )
                .await?;
                if page.items.is_empty() {
                    ensure!(cursor.is_some(), "the first page is never empty");
                    ensure!(page.next_cursor.is_none(), "an empty page ends the history");
                    break;
                }
                ensure!(page.items.len() == 1);
                let item = &page.items[0];
                ensure!(item.kind == BridgeStatisticsRecordKind::Native);
                ensure!(item.observation.unit == BridgeStatisticsUnit::ApiAttempt);
                ensure!(item.observation.source == BridgeStatisticsSource::NativeApi);
                ensure!(seen.insert(item.observation.record_id.clone()));
                match page.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
            ensure!(seen.len() as u64 == succeeded);

            let unknown = query_agent_statistics_on(
                &env.runtime,
                BridgeAgentKey {
                    session_id: agent.session_id.clone(),
                    agent_id: "unknown-agent".into(),
                },
            )
            .await
            .err()
            .context("an unknown agent resolved to statistics")?;
            ensure!(unknown.code == BridgeErrorCode::NotFound);
            let blank = query_agent_statistics_on(
                &env.runtime,
                BridgeAgentKey {
                    session_id: " ".into(),
                    agent_id: agent.agent_id.clone(),
                },
            )
            .await
            .err()
            .context("a blank identity was admitted")?;
            ensure!(blank.code == BridgeErrorCode::InvalidArgument);
            for limit in [0, 129] {
                let invalid = query_agent_statistics_history_on(
                    &env.runtime,
                    agent.clone(),
                    None,
                    Some(limit),
                    false,
                    None,
                )
                .await
                .err()
                .context("an out-of-range page limit was admitted")?;
                ensure!(invalid.code == BridgeErrorCode::InvalidArgument);
            }
            Ok(())
        }
        .await;
        env.finish(result).await
    }

    #[tokio::test]
    async fn agent_observation_starts_from_a_baseline_and_close_releases_only_this_subscription()
    -> Result<()> {
        let env = Environment::new().await?;
        let result = async {
            let scope = ScopeOwner::new("bridge", tokio::runtime::Handle::current());
            let factory = BridgeObservationFactory::new(env.runtime.clone(), scope.handle());
            let agent = root_agent(&env).await?;
            let observation = factory
                .open_observation(BridgeObservationRequest::AgentStatistics(agent.clone()))
                .await?;
            let queried = env
                .runtime
                .statistics()
                .query_agent(agent.clone().try_into()?)
                .await?;

            // 首帧是注册时同 revision 的完整基线，而不是增量或空快照。
            let first = tokio::time::timeout(Duration::from_secs(5), observation.next())
                .await
                .context("the agent observation did not deliver its baseline")?
                .context("agent statistics observation failed")?;
            let BridgeObservationFrame::Snapshot { stamp, value } = first else {
                anyhow::bail!("the first agent observation frame was not a snapshot");
            };
            let BridgeObservationValue::AgentStatistics(snapshot) = *value else {
                anyhow::bail!("unexpected observation value variant");
            };
            let expected_key =
                serde_json::json!(["statistics.agent.v1", agent.session_id, agent.agent_id])
                    .to_string();
            ensure!(stamp.resource_key == expected_key);
            ensure!(snapshot.agent == agent);
            ensure!(
                snapshot.totals.native_api_attempts.succeeded
                    == queried.totals.native_api_attempts.succeeded
            );
            ensure!(snapshot.revision >= queried.revision);

            // 未知 Agent 不建立订阅；关闭的作用域拒绝新订阅。
            let unknown = match factory
                .open_observation(BridgeObservationRequest::AgentStatistics(BridgeAgentKey {
                    session_id: agent.session_id.clone(),
                    agent_id: "unknown-agent".into(),
                }))
                .await
            {
                Err(error) => error,
                Ok(_) => anyhow::bail!("an unknown agent received a statistics observation"),
            };
            ensure!(unknown.code == BridgeErrorCode::NotFound);
            let other = factory
                .open_observation(BridgeObservationRequest::AgentStatistics(agent.clone()))
                .await?;

            // 关闭一个订阅不影响另一个订阅，也不停止业务运行时。
            observation.close().await?;
            let still_open = tokio::time::timeout(Duration::from_secs(5), other.next())
                .await
                .context("the sibling subscription stopped with the closed one")?
                .context("sibling agent statistics observation failed")?;
            ensure!(matches!(
                still_open,
                BridgeObservationFrame::Snapshot { .. }
            ));
            other.close().await?;
            ensure!(
                env.runtime.runtime_snapshot().await?.state.kind()
                    == pl_studio_runtime::StudioRuntimeStateKind::Ready
            );
            let report = scope
                .close(tokio::time::Instant::now() + Duration::from_secs(5))
                .await;
            ensure!(report.is_clean(), "scope did not close: {report:?}");
            Ok(())
        }
        .await;
        env.finish(result).await
    }
}
