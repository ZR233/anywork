use pl_studio_runtime::SessionCostsSnapshot;

use crate::api::studio::types::{
    BridgePurposeCostSnapshot, BridgeSessionCostSnapshot, BridgeSessionCostsSnapshot,
};

impl From<SessionCostsSnapshot> for BridgeSessionCostsSnapshot {
    fn from(value: SessionCostsSnapshot) -> Self {
        Self {
            session_id: value.session_id.into_string(),
            root_agent_id: value.root_agent_id,
            root_thread_id: value.root_thread_id,
            archived: value.archived,
            ledger_revision: value.ledger_revision,
            statistics_pending: value.statistics_pending,
            global_writer_statistics_gap: value.global_writer_statistics_gap,
            cost: value.cost.map(|cost| BridgeSessionCostSnapshot {
                purpose_costs: cost
                    .purpose_costs
                    .into_iter()
                    .map(|purpose| BridgePurposeCostSnapshot {
                        purpose: purpose.purpose,
                        costs: (&purpose.costs).into(),
                    })
                    .collect(),
                costs: (&cost.costs).into(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::studio::types::cost::BridgeCostCompleteness;
    use pl_studio_runtime::{SessionId, StudioSessionCostSnapshot};

    #[test]
    fn session_cost_preserves_currency_precision_and_uncertainty_per_dimension() {
        let cost: StudioSessionCostSnapshot = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../test/fixtures/session_cost_snapshot.json"
        )))
        .unwrap();

        let snapshot = BridgeSessionCostsSnapshot::from(SessionCostsSnapshot {
            session_id: SessionId::new("session").unwrap(),
            root_agent_id: "agent".into(),
            root_thread_id: cost.root_thread_id,
            archived: true,
            ledger_revision: u64::MAX,
            statistics_pending: false,
            global_writer_statistics_gap: true,
            cost: Some(pl_studio_runtime::CommittedSessionCosts {
                purpose_costs: cost.purpose_costs,
                costs: cost.costs,
            }),
        })
        .cost
        .unwrap();
        let standard = &snapshot.costs.standard;
        assert_eq!(standard.completeness, BridgeCostCompleteness::Complete);
        let [eur, usd] = standard.amounts.as_slice() else {
            panic!("expected separate currencies")
        };
        assert_eq!(
            (eur.currency.as_str(), eur.known_amount.as_str()),
            ("EUR", "0.0000000000000000000000000001")
        );
        assert_eq!(
            (usd.currency.as_str(), usd.known_amount.as_str()),
            ("USD", "0.25")
        );
        assert_eq!(usd.estimated_amount.as_deref(), Some("0.25"));
        assert_eq!(usd.confirmed_amount, None);
        assert_eq!(
            snapshot.costs.actual.completeness,
            BridgeCostCompleteness::Partial
        );
        assert_eq!(
            snapshot.costs.actual.amounts[0].confirmed_amount.as_deref(),
            Some("0.4")
        );
        assert_eq!(
            snapshot.costs.actual.coverage.acp_prompts.unknown_records,
            1
        );
        let [purpose] = snapshot.purpose_costs.as_slice() else {
            panic!("expected the main purpose")
        };
        assert_eq!(purpose.purpose.as_deref(), Some("main"));
        assert_eq!(
            purpose.costs.actual.completeness,
            BridgeCostCompleteness::Unknown
        );
        assert!(purpose.costs.actual.amounts.is_empty());
    }
}
