//! Exact reversible amounts for committed cost material.

use std::collections::BTreeMap;

use num_bigint::BigUint;
use pl_model_types::model::{Currency, Decimal};
use serde::{Deserialize, Serialize};

use crate::{
    CostCompleteness, CostCoverage, CostRecordCoverage, CostSummary, CostTotals, CurrencyTotal,
    StatisticsArithmeticError, StatisticsCounter,
};

/// One selected cost dimension with its reversible amounts and coverage evidence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedCostDimension {
    pub amounts: CostAccumulator,
    pub coverage: CostCoverage,
    pub session_nonzero: bool,
    pub session_zero: bool,
}

/// Independent standard and actual contributions selected over the same facts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedCosts {
    pub standard: SelectedCostDimension,
    pub actual: SelectedCostDimension,
}

/// Reversible committed cost state for one Agent, Session, or purpose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommittedCosts {
    standard: CommittedDimension,
    actual: CommittedDimension,
}

impl CommittedCosts {
    /// Append to a private read accumulator. On error the reader discards it.
    #[cfg(feature = "ledger")]
    pub(crate) fn append_selected(
        &mut self,
        source: &SelectedCosts,
    ) -> Result<(), StatisticsArithmeticError> {
        self.standard.apply(&source.standard, false)?;
        self.actual.apply(&source.actual, false)
    }

    /// Merge another read aggregate without cloning the destination on every row.
    #[cfg(feature = "ledger")]
    pub(crate) fn append_aggregate(
        &mut self,
        source: &Self,
    ) -> Result<(), StatisticsArithmeticError> {
        self.standard.merge(&source.standard, false)?;
        self.actual.merge(&source.actual, false)
    }

    /// Replace one selected contribution after applying the pricing and coverage rules.
    ///
    /// # Errors
    ///
    /// Leaves the committed state unchanged if retraction or counter arithmetic fails.
    pub fn replace(
        &mut self,
        before: Option<&SelectedCosts>,
        after: Option<&SelectedCosts>,
    ) -> Result<(), StatisticsArithmeticError> {
        let mut next = self.clone();
        for (source, retract) in [(before, true), (after, false)] {
            if let Some(source) = source {
                next.standard.apply(&source.standard, retract)?;
                next.actual.apply(&source.actual, retract)?;
            }
        }
        *self = next;
        Ok(())
    }

    /// Replace an Agent or purpose aggregate inside its containing Session.
    ///
    /// # Errors
    ///
    /// A failed retraction or counter adjustment leaves the previous state available.
    pub fn replace_aggregate(
        &mut self,
        before: Option<&Self>,
        after: Option<&Self>,
    ) -> Result<(), StatisticsArithmeticError> {
        let mut next = self.clone();
        for (source, retract) in [(before, true), (after, false)] {
            if let Some(source) = source {
                next.standard.merge(&source.standard, retract)?;
                next.actual.merge(&source.actual, retract)?;
            }
        }
        *self = next;
        Ok(())
    }

    /// Returns persistent source-selection conflicts in either cost dimension.
    pub fn has_source_gap(&self) -> bool {
        [&self.standard, &self.actual].into_iter().any(|dimension| {
            dimension.record_conflicts != 0 || dimension.permanent_report_gaps != 0
        })
    }

    /// Build a summary from compact state. Per-stream coverage detail is held by the selected
    /// source and can be attached by an explicit analysis query without affecting these totals.
    pub fn snapshot(&self) -> CostSummary {
        CostSummary {
            standard: self.standard.snapshot(),
            actual: self.actual.snapshot(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct CommittedDimension {
    amounts: CostAccumulator,
    native: CostRecordCoverage,
    acp: CostRecordCoverage,
    report_nonzero: u64,
    report_zero: u64,
    unresolved_reports: u64,
    permanent_report_gaps: u64,
    arithmetic_gaps: u64,
    record_conflicts: u64,
}

impl CommittedDimension {
    fn apply(
        &mut self,
        source: &SelectedCostDimension,
        retract: bool,
    ) -> Result<(), StatisticsArithmeticError> {
        let coverage = &source.coverage;
        self.amounts.apply_group(&source.amounts, retract)?;
        apply_records(&mut self.native, &coverage.native_attempts, retract)?;
        apply_records(&mut self.acp, &coverage.acp_prompts, retract)?;
        let unresolved = coverage
            .session_reports
            .iter()
            .any(|scope| !scope.unresolved_scope.is_empty());
        let permanent = coverage.session_reports.iter().any(|scope| {
            scope
                .unresolved_scope
                .iter()
                .copied()
                .any(super::aggregate::permanent_gap)
        });
        for (target, present) in [
            (&mut self.report_nonzero, source.session_nonzero),
            (&mut self.report_zero, source.session_zero),
            (&mut self.unresolved_reports, unresolved),
            (&mut self.permanent_report_gaps, permanent),
            (&mut self.arithmetic_gaps, coverage.arithmetic_gap),
            (&mut self.record_conflicts, coverage.record_conflict),
        ] {
            adjust(target, u64::from(present), retract)?;
        }
        Ok(())
    }

    fn merge(&mut self, source: &Self, retract: bool) -> Result<(), StatisticsArithmeticError> {
        self.amounts.apply_group(&source.amounts, retract)?;
        apply_records(&mut self.native, &source.native, retract)?;
        apply_records(&mut self.acp, &source.acp, retract)?;
        for (target, count) in [
            (&mut self.report_nonzero, source.report_nonzero),
            (&mut self.report_zero, source.report_zero),
            (&mut self.unresolved_reports, source.unresolved_reports),
            (
                &mut self.permanent_report_gaps,
                source.permanent_report_gaps,
            ),
            (&mut self.arithmetic_gaps, source.arithmetic_gaps),
            (&mut self.record_conflicts, source.record_conflicts),
        ] {
            adjust(target, count, retract)?;
        }
        Ok(())
    }

    fn snapshot(&self) -> CostTotals {
        let (amounts, mut arithmetic_gap) = self.amounts.snapshot();
        let mut total = |native: u64, acp: u64| {
            native.checked_add(acp).unwrap_or_else(|| {
                arithmetic_gap = true;
                0
            })
        };
        let known_nonzero_records = total(
            self.native.known_nonzero_records,
            self.acp.known_nonzero_records,
        );
        let zero_cost_records = total(self.native.zero_cost_records, self.acp.zero_cost_records);
        let unknown_records = total(self.native.unknown_records, self.acp.unknown_records);
        arithmetic_gap |= self.arithmetic_gaps != 0;
        let record_conflict = self.record_conflicts != 0;
        let completeness = cost_completeness(
            known_nonzero_records != 0 || self.report_nonzero != 0,
            zero_cost_records != 0 || self.report_zero != 0,
            unknown_records != 0
                || arithmetic_gap
                || record_conflict
                || self.unresolved_reports != 0,
        );
        CostTotals {
            amounts,
            coverage: CostCoverage {
                known_nonzero_records,
                zero_cost_records,
                unknown_records,
                arithmetic_gap,
                record_conflict,
                native_attempts: self.native.clone(),
                acp_prompts: self.acp.clone(),
                session_reports: Vec::new(),
                has_unresolved_reports: self.unresolved_reports != 0,
            },
            completeness,
        }
    }
}

fn apply_records(
    target: &mut CostRecordCoverage,
    source: &CostRecordCoverage,
    retract: bool,
) -> Result<(), StatisticsArithmeticError> {
    for (stored, delta) in [
        (
            &mut target.known_nonzero_records,
            source.known_nonzero_records,
        ),
        (&mut target.zero_cost_records, source.zero_cost_records),
        (&mut target.unknown_records, source.unknown_records),
        (&mut target.estimated_records, source.estimated_records),
        (&mut target.confirmed_records, source.confirmed_records),
        (
            &mut target.covered_by_session_report,
            source.covered_by_session_report,
        ),
    ] {
        adjust(stored, delta, retract)?;
    }
    Ok(())
}

fn adjust(target: &mut u64, delta: u64, retract: bool) -> Result<(), StatisticsArithmeticError> {
    *target = if retract {
        target
            .checked_sub(delta)
            .ok_or(StatisticsArithmeticError::Underflow { counter: AMOUNT })?
    } else {
        target
            .checked_add(delta)
            .ok_or_else(|| super::super::overflow(AMOUNT))?
    };
    Ok(())
}

pub(super) fn cost_completeness(nonzero: bool, zero: bool, incomplete: bool) -> CostCompleteness {
    use CostCompleteness::*;
    match (nonzero, zero, incomplete) {
        (false, false, false) => Empty,
        (false, false, true) => Unknown,
        (_, _, true) => Partial,
        (true, _, false) => Complete,
        (false, true, false) => CompleteZero,
    }
}

const AMOUNT: StatisticsCounter = StatisticsCounter::CostContributions;

/// Exact accumulated estimated and confirmed amounts, grouped by currency.
///
/// A bucket retains the count of known values because zero can be reported explicitly.
/// Amounts are stored in units of 10⁻²⁸, the finest supported Decimal scale.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostAccumulator(BTreeMap<Currency, CurrencyAmounts>);

impl CostAccumulator {
    /// Apply or retract an effective contribution that already passed cost source selection.
    ///
    /// # Errors
    ///
    /// Rejects a retraction that exceeds the recorded amount or count, and a count overflow.
    pub fn apply_amount(
        &mut self,
        currency: &Currency,
        amount: Decimal,
        confirmed: bool,
        retract: bool,
    ) -> Result<(), StatisticsArithmeticError> {
        self.apply_amount_copies(currency, amount, confirmed, 1, retract)
    }

    pub(super) fn apply_amount_copies(
        &mut self,
        currency: &Currency,
        amount: Decimal,
        confirmed: bool,
        copies: u64,
        retract: bool,
    ) -> Result<(), StatisticsArithmeticError> {
        let Some(mut coefficient) = coefficient(amount) else {
            return Err(StatisticsArithmeticError::Underflow { counter: AMOUNT });
        };
        if copies != 1 {
            coefficient *= copies;
        }
        let mut result = self.0.get(currency).cloned().unwrap_or_default();
        let bucket = if confirmed {
            &mut result.confirmed
        } else {
            &mut result.estimated
        };
        bucket.apply(&coefficient, copies, retract)?;
        self.store(currency, result);
        Ok(())
    }

    pub(super) fn add_report_span(
        &mut self,
        currency: &Currency,
        reported: Decimal,
        baseline: Decimal,
        movements: u64,
        confirmed: bool,
    ) -> bool {
        let Some((reported, baseline)) = coefficient(reported).zip(coefficient(baseline)) else {
            return false;
        };
        if reported < baseline {
            return false;
        }
        let mut result = self.0.get(currency).cloned().unwrap_or_default();
        let bucket = if confirmed {
            &mut result.confirmed
        } else {
            &mut result.estimated
        };
        if bucket
            .apply(&(reported - baseline), movements, false)
            .is_err()
        {
            return false;
        }
        self.store(currency, result);
        true
    }

    /// Apply or retract the exact state of a selected source group.
    ///
    /// # Errors
    ///
    /// A change that exceeds the stored amount or count, or overflows a count, leaves this
    /// accumulator unchanged.
    pub fn apply_group(
        &mut self,
        group: &Self,
        retract: bool,
    ) -> Result<(), StatisticsArithmeticError> {
        let mut changes = Vec::with_capacity(group.0.len());
        for (currency, source) in &group.0 {
            let mut target = self.0.get(currency).cloned().unwrap_or_default();
            target.estimated.apply(
                &source.estimated.coefficient,
                source.estimated.count,
                retract,
            )?;
            target.confirmed.apply(
                &source.confirmed.coefficient,
                source.confirmed.count,
                retract,
            )?;
            changes.push((currency, target));
        }
        for (currency, target) in changes {
            self.store(currency, target);
        }
        Ok(())
    }

    /// Returns exact representable currency totals and an arithmetic gap indicator.
    pub fn snapshot(&self) -> (Vec<CurrencyTotal>, bool) {
        let mut gap = false;
        let amounts = self
            .0
            .iter()
            .filter_map(|(currency, state)| {
                let estimated_amount = state.estimated.snapshot();
                let confirmed_amount = state.confirmed.snapshot();
                let known_amount =
                    decimal(&state.estimated.coefficient + &state.confirmed.coefficient);
                match (estimated_amount, confirmed_amount, known_amount) {
                    (Some(estimated_amount), Some(confirmed_amount), Some(known_amount)) => {
                        Some(CurrencyTotal {
                            currency: currency.clone(),
                            known_amount,
                            estimated_amount,
                            confirmed_amount,
                        })
                    }
                    _ => {
                        gap = true;
                        None
                    }
                }
            })
            .collect();
        (amounts, gap)
    }

    fn store(&mut self, currency: &Currency, amounts: CurrencyAmounts) {
        if amounts.estimated.count == 0 && amounts.confirmed.count == 0 {
            self.0.remove(currency);
        } else {
            self.0.insert(currency.clone(), amounts);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct CurrencyAmounts {
    estimated: Amount,
    confirmed: Amount,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Amount {
    coefficient: BigUint,
    count: u64,
}

impl Amount {
    fn apply(
        &mut self,
        coefficient: &BigUint,
        count: u64,
        retract: bool,
    ) -> Result<(), StatisticsArithmeticError> {
        if retract {
            let error = StatisticsArithmeticError::Underflow { counter: AMOUNT };
            let remaining = self.count.checked_sub(count).ok_or(error)?;
            if self.coefficient < *coefficient
                || (remaining == 0 && self.coefficient != *coefficient)
            {
                return Err(error);
            }
            self.coefficient -= coefficient;
            self.count = remaining;
        } else {
            self.count = self
                .count
                .checked_add(count)
                .ok_or_else(|| super::super::overflow(AMOUNT))?;
            self.coefficient += coefficient;
        }
        Ok(())
    }

    fn snapshot(&self) -> Option<Option<Decimal>> {
        if self.count == 0 {
            Some(None)
        } else {
            decimal(self.coefficient.clone()).map(Some)
        }
    }
}

fn coefficient(amount: Decimal) -> Option<BigUint> {
    let mantissa = u128::try_from(amount.mantissa()).ok()?;
    let factor = 10_u128.pow(Decimal::MAX_SCALE - amount.scale());
    Some(BigUint::from(mantissa) * factor)
}

fn decimal(coefficient: BigUint) -> Option<Decimal> {
    let digits = coefficient.to_str_radix(10);
    let zeros = digits
        .bytes()
        .rev()
        .take_while(|digit| *digit == b'0')
        .count();
    let remove = zeros.min(Decimal::MAX_SCALE as usize).min(digits.len() - 1);
    let mantissa = digits[..digits.len() - remove].parse().ok()?;
    Decimal::try_from_i128_with_scale(mantissa, Decimal::MAX_SCALE - remove as u32).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_fractional_costs_survive_serialization_and_retraction() {
        let usd = Currency::new("USD").unwrap();
        let cent = Decimal::try_new(1, 2).unwrap();
        let fractional = Decimal::try_from_i128_with_scale(1, Decimal::MAX_SCALE).unwrap();
        let mut state = CostAccumulator::default();
        state.apply_amount(&usd, Decimal::MAX, true, false).unwrap();
        state.apply_amount(&usd, fractional, false, false).unwrap();
        assert_eq!(state.snapshot(), (Vec::new(), true));
        let encoded = serde_json::to_string(&state).unwrap();
        let mut state: CostAccumulator = serde_json::from_str(&encoded).unwrap();
        state.apply_amount(&usd, fractional, false, true).unwrap();
        let (amounts, gap) = state.snapshot();
        assert!(!gap);
        assert_eq!(amounts[0].confirmed_amount, Some(Decimal::MAX));
        assert_eq!(amounts[0].estimated_amount, None);
        state.apply_amount(&usd, Decimal::MAX, true, true).unwrap();

        let mut group = CostAccumulator::default();
        group.apply_amount(&usd, cent, true, false).unwrap();
        group
            .apply_amount(&usd, Decimal::ZERO, false, false)
            .unwrap();
        state.apply_group(&group, false).unwrap();
        assert_eq!(state.snapshot().0[0].estimated_amount, Some(Decimal::ZERO));
        state.apply_group(&group, true).unwrap();
        assert_eq!(state.snapshot(), (Vec::new(), false));
        assert!(state.apply_group(&group, true).is_err());
        assert_eq!(state.snapshot(), (Vec::new(), false));
    }
}
