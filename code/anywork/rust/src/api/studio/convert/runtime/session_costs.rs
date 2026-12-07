use crate::api::studio::types::{
    BridgePurposeCostSnapshot, BridgeSessionCostSnapshot, BridgeSessionCostsSource,
    BridgeSessionCostsState,
};

pub(crate) fn bridge_session_costs_state(
    value: pl_studio_runtime::StudioSessionCostsState,
) -> BridgeSessionCostsState {
    BridgeSessionCostsState {
        root_thread_id: value.root_thread_id,
        revision: value.revision,
        updated_at: value.updated_at,
        statistics_pending: value.statistics_pending,
        statistics_gap: value.statistics_gap,
        read_failed: value.read_failed,
        source: value.source.map(|source| BridgeSessionCostsSource {
            owner_epoch: source.owner_epoch,
            session_id: source.session_id,
            archived: source.archived,
            ledger_revision: source.ledger_revision,
            directory_revision: source.directory_revision,
            admitted_ticket: source.admitted_ticket,
            processed_ticket: source.processed_ticket,
            writer_status_revision: source.writer_status_revision,
        }),
        cost: value.cost.map(|cost| BridgeSessionCostSnapshot {
            root_thread_id: cost.root_thread_id,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::studio::types::cost::BridgeCostCompleteness;
    use pl_studio_runtime::{StudioSessionCostSnapshot, StudioSessionCostsState};

    #[test]
    fn session_cost_preserves_currency_precision_and_uncertainty_per_dimension() {
        let cost: StudioSessionCostSnapshot = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../test/fixtures/session_cost_snapshot.json"
        )))
        .unwrap();

        let bridge = bridge_session_costs_state(StudioSessionCostsState {
            root_thread_id: "root".into(),
            revision: u64::MAX,
            updated_at: 1000,
            statistics_pending: false,
            statistics_gap: true,
            read_failed: false,
            cost: Some(cost),
            source: None,
        });
        assert_eq!(bridge.revision, u64::MAX);
        assert!(bridge.statistics_gap);
        let snapshot = bridge.cost.unwrap();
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
