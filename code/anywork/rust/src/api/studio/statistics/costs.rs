//! Committed ledger costs; all reduction and source selection stay in the runtime.

use pl_studio_runtime::{
    CostGroupBy, CostGroupKey, CostQuery, CostScope, CostTimeRange, SessionId, StudioRuntime,
};

use super::convert::{bridge_agent_key, health};
use super::types::agent::BridgeAgentKey;
use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::types::BridgeError;
use crate::api::studio::types::cost::{BridgeCostGroup, BridgeCostGroupKey, BridgeCostProjection};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeCostScope {
    Global,
    Session { session_id: String },
    Agent { agent: BridgeAgentKey },
    Account { account_id: String },
}

/// UTC Unix seconds, inclusive start and exclusive end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeCostTimeRange {
    pub start_utc: i64,
    pub end_utc: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeCostGroupBy {
    Agent,
    Account,
    Model,
    Purpose,
    UtcDay,
}

/// Read both cost dimensions and the requested grouping at the same committed revision.
pub async fn query_usage_costs(
    scope: BridgeCostScope,
    time_range: Option<BridgeCostTimeRange>,
    group_by: Option<BridgeCostGroupBy>,
) -> Result<BridgeCostProjection, BridgeError> {
    let bridge = active_bridge().await?;
    query_usage_costs_on(&bridge.studio, scope, time_range, group_by).await
}

pub(super) async fn query_usage_costs_on(
    runtime: &StudioRuntime,
    scope: BridgeCostScope,
    time_range: Option<BridgeCostTimeRange>,
    group_by: Option<BridgeCostGroupBy>,
) -> Result<BridgeCostProjection, BridgeError> {
    let session;
    let agent;
    let scope = match &scope {
        BridgeCostScope::Global => CostScope::Global,
        BridgeCostScope::Session { session_id } => {
            session = SessionId::new(session_id.clone())
                .map_err(|_| BridgeError::invalid_argument("sessionId must not be empty"))?;
            CostScope::Session(&session)
        }
        BridgeCostScope::Agent { agent: key } => {
            agent = key.clone().try_into()?;
            CostScope::Agent(&agent)
        }
        BridgeCostScope::Account { account_id } if !account_id.trim().is_empty() => {
            CostScope::Account(account_id)
        }
        BridgeCostScope::Account { .. } => {
            return Err(BridgeError::invalid_argument("accountId must not be empty"));
        }
    };
    let time_range: Option<CostTimeRange> = time_range
        .map(|range| {
            if range.start_utc >= range.end_utc {
                return Err(BridgeError::invalid_argument(
                    "startUtc must be less than endUtc",
                ));
            }
            Ok(range.start_utc..range.end_utc)
        })
        .transpose()?;
    let group_by = group_by.map(|group| match group {
        BridgeCostGroupBy::Agent => CostGroupBy::Agent,
        BridgeCostGroupBy::Account => CostGroupBy::Account,
        BridgeCostGroupBy::Model => CostGroupBy::Model,
        BridgeCostGroupBy::Purpose => CostGroupBy::Purpose,
        BridgeCostGroupBy::UtcDay => CostGroupBy::UtcDay,
    });
    let projection = runtime
        .statistics()
        .query_usage_costs(&CostQuery {
            scope,
            time_range,
            group_by,
            include_report_details: false,
        })
        .await?;
    Ok(BridgeCostProjection {
        revision: projection.revision,
        costs: (&projection.costs).into(),
        groups: projection
            .groups
            .into_iter()
            .map(|group| BridgeCostGroup {
                key: match group.key {
                    CostGroupKey::Agent(agent) => BridgeCostGroupKey::Agent {
                        agent: bridge_agent_key(&agent),
                    },
                    CostGroupKey::Account(account_id) => BridgeCostGroupKey::Account { account_id },
                    CostGroupKey::Model(model_id) => BridgeCostGroupKey::Model { model_id },
                    CostGroupKey::Purpose(purpose) => BridgeCostGroupKey::Purpose { purpose },
                    CostGroupKey::Day(utc_day) => BridgeCostGroupKey::Day { utc_day },
                    CostGroupKey::Unattributed => BridgeCostGroupKey::Unattributed,
                },
                costs: (&group.costs).into(),
            })
            .collect(),
        health: health(&projection.health),
    })
}
