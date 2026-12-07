use pl_model_types::model::{Decimal, checked_add_decimal};

use crate::input::cost_evidence_rank;
use crate::{
    AcpCostCoverageScope, AcpCostDelta, AcpCostGap, AcpCostInterval, AcpCostObservation,
    AcpCostSessionOrigin,
};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Stream {
    pub(super) report: AcpCostObservation,
    pub(super) baseline: Decimal,
    pub(super) deltas: Vec<AcpCostDelta>,
    pub(super) delta_count: u64,
    pub(super) adopted: bool,
    pub(super) covered: Option<AcpCostInterval>,
    pub(super) zero_at: Option<i64>,
    anchor: Option<u64>,
    // Keep order guards even when a same-value report does not change published material.
    pub(super) last: AcpCostObservation,
    last_covered: Option<(u64, Decimal, u8)>,
}

type Rejected = (AcpCostGap, &'static str);

impl Stream {
    pub(super) fn new(report: AcpCostObservation) -> Self {
        let adopted = report.origin == AcpCostSessionOrigin::Adopted;
        let interval = interval(&report);
        let anchor = if adopted {
            interval.map(|scope| scope.end)
        } else {
            Some(0)
        };
        let baseline = if adopted {
            report.reported_amount
        } else {
            Decimal::ZERO
        };
        let classified = report.kind.classified().is_some();
        let covered = interval.filter(|scope| {
            classified && !adopted && Some(scope.start) == anchor && scope.start < scope.end
        });
        let deltas = if classified && !adopted && report.reported_amount > Decimal::ZERO {
            vec![AcpCostDelta {
                observed_at: report.observed_at,
                amount: report.reported_amount,
            }]
        } else {
            Vec::new()
        };
        let zero_at = covered
            .filter(|_| report.reported_amount.is_zero())
            .map(|_| report.observed_at);
        let last_covered = covered.map(|scope| {
            (
                scope.end,
                report.reported_amount,
                cost_evidence_rank(report.classification.evidence),
            )
        });
        Self {
            last: report.clone(),
            report,
            baseline,
            delta_count: deltas.len() as u64,
            deltas,
            adopted,
            covered,
            anchor,
            zero_at,
            last_covered,
        }
    }

    pub(super) fn advance(&mut self, incoming: AcpCostObservation) -> Result<bool, Rejected> {
        if self.last == incoming {
            return Ok(false);
        }
        let same_instance = incoming.instance_id == self.last.instance_id;
        if incoming.observed_at < self.last.observed_at
            || same_instance && incoming.source_sequence < self.last.source_sequence
        {
            return Err((
                AcpCostGap::OutOfOrder,
                "ACP cost report arrived out of order",
            ));
        }
        if same_instance && incoming.source_sequence == self.last.source_sequence {
            return Err((
                AcpCostGap::Conflict,
                "ACP cost reports disagree at one sequence",
            ));
        }
        if incoming.reported_amount < self.report.reported_amount {
            return Err((AcpCostGap::Regression, "ACP cumulative amount regressed"));
        }
        let classification = &incoming.classification;
        let previous = &self.report.classification;
        let rank = cost_evidence_rank(classification.evidence);
        let previous_rank = cost_evidence_rank(previous.evidence);
        let classified = incoming.kind.classified().is_some();
        let interval = interval(&incoming);
        let scoped = interval.filter(|scope| {
            classified && Some(scope.start) == self.anchor && scope.start < scope.end
        });
        if classified
            && (rank < previous_rank || rank == previous_rank && classification != previous)
        {
            return Err((
                AcpCostGap::Conflict,
                "ACP cost report contradicts settled evidence",
            ));
        }
        if let Some(scope) = scoped
            && let Some((previous_end, previous_amount, previous_rank)) = self.last_covered
        {
            if scope.end < previous_end {
                return Err((AcpCostGap::Regression, "ACP cumulative coverage regressed"));
            }
            if scope.end == previous_end
                && rank == previous_rank
                && incoming.reported_amount != previous_amount
            {
                return Err((
                    AcpCostGap::Conflict,
                    "ACP cost report contradicts settled coverage",
                ));
            }
        }
        let delta = if classified {
            // The model helper detects scale loss that Decimal::checked_sub can round away.
            checked_add_decimal(incoming.reported_amount, -self.report.reported_amount).ok_or((
                AcpCostGap::Arithmetic,
                "ACP cumulative delta is not exactly representable",
            ))?
        } else {
            Decimal::ZERO
        };
        let delta_count = self
            .delta_count
            .checked_add(u64::from(!delta.is_zero()))
            .ok_or((AcpCostGap::Arithmetic, "ACP cost delta count overflowed"))?;
        let changed = incoming.reported_amount != self.report.reported_amount
            || incoming.coverage_scope != self.report.coverage_scope
            || classification != previous;
        self.last = incoming.clone();
        self.delta_count = delta_count;
        if changed {
            if !delta.is_zero() {
                self.deltas.push(AcpCostDelta {
                    observed_at: incoming.observed_at,
                    amount: delta,
                });
            }
            self.covered = scoped;
            if let Some(scope) = scoped {
                self.last_covered = Some((scope.end, incoming.reported_amount, rank));
                if self.delta_count == 0 {
                    self.zero_at.get_or_insert(incoming.observed_at);
                }
            }
            self.report = incoming;
        }
        Ok(changed)
    }
}

fn interval(report: &AcpCostObservation) -> Option<AcpCostInterval> {
    match report.coverage_scope {
        AcpCostCoverageScope::LocalInterval(scope) => Some(scope),
        AcpCostCoverageScope::Unspecified => None,
    }
}
