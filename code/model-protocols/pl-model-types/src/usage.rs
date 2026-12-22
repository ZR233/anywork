//! Provider-independent analysis of raw usage and checked, bounded accounting diagnostics.
//!
//! Raw reports are never repaired. Products adapt their wire report to [`ModelUsage`] and add
//! monetary contributions separately; both plain storage and product storage use this reducer.

use serde::{Deserialize, Serialize};

use crate::model::ModelUsage;

pub const RECENT_USAGE_GAP_LIMIT: usize = 8;
pub const USAGE_PURPOSE_LIMIT: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageStatus {
    /// Explicit migration provenance when an old projection did not retain the raw report.
    LegacyUnknown,
    Missing,
    Partial,
    Reported,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageField {
    Input,
    Output,
    CacheRead,
    CacheWrite,
    Reasoning,
    Total,
    InferenceCount,
    CachePair,
    ThroughputPair,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageIssueReason {
    Unreported,
    NonTerminalSample,
    Inconsistent,
    Overflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageIssue {
    pub field: UsageField,
    pub reason: UsageIssueReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageOutcome {
    Succeeded,
    Rejected,
    Cancelled,
    Failed,
    Interrupted,
}

/// Opaque product purpose and real invocation identity; core does not interpret either.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSource {
    pub thread_id: String,
    pub call_id: String,
    pub turn_id: Option<String>,
    pub effect_sequence: u64,
    pub observed_at: i64,
    pub purpose: Option<String>,
    pub outcome: UsageOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageObservation {
    pub source: UsageSource,
    pub status: UsageStatus,
    pub usage: ModelUsage,
    pub issues: Vec<UsageIssue>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    pub inference_count: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_prompt_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCacheSummary {
    pub input_tokens: u64,
    pub read_tokens: u64,
    pub sample_count: u64,
    pub incomplete: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageContextSummary {
    /// Last usable context observation. Zero in a legacy summary does not prove an explicit zero.
    pub tokens: u64,
    pub latest_call: Option<UsageObservation>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageThroughputSummary {
    pub turn_id: String,
    pub completion_tokens: u64,
    pub response_millis: u64,
}

/// A validated numerator/denominator pair from a successful primary call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageThroughputSample {
    pub output_tokens: u64,
    pub response_millis: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageOutcomeCount {
    pub outcome: UsageOutcome,
    pub calls: u64,
    pub incomplete_calls: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePurposeCount {
    pub purpose: Option<String>,
    pub calls: u64,
    pub incomplete_calls: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageIssueCount {
    pub issue: UsageIssue,
    pub calls: u64,
}

/// How much of a counter is actually known; `Partial` always means a known value or lower bound
/// alongside unconfirmed coverage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Completeness {
    Complete,
    Partial,
    /// Nothing was ever reported; a zero value is not a measured zero and must not be rendered as
    /// one.
    #[default]
    Unknown,
}

/// Reason why a single field report or same-receipt pair failed validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldInvalidReason {
    Inconsistent,
    Overflow,
}

/// Evidence classification of one numeric usage field in one observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldReport {
    Reported(u64),
    Estimated(u64),
    Unreported,
    NotApplicable,
    Invalid(FieldInvalidReason),
}

/// Finite public reason explaining why a field or metric is not `Complete`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CoverageReason {
    ProviderUnreported,
    NotApplicable,
    NonTerminal,
    CancelledBeforeUsage,
    Invalid,
    LegacyUnknown,
    LedgerAdmissionGap,
    Overflow,
}

impl CoverageReason {
    pub const ALL: [Self; 8] = [
        Self::ProviderUnreported,
        Self::NotApplicable,
        Self::NonTerminal,
        Self::CancelledBeforeUsage,
        Self::Invalid,
        Self::LegacyUnknown,
        Self::LedgerAdmissionGap,
        Self::Overflow,
    ];

    const fn bit(self) -> u16 {
        1u16 << (self as u16)
    }
}

/// Compact `Copy` bitset of [`CoverageReason`] values serialized as a camelCase string array.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct CoverageReasons(u16);

impl CoverageReasons {
    pub const EMPTY: Self = Self(0);

    pub const fn new() -> Self {
        Self(0)
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub fn insert(&mut self, reason: CoverageReason) {
        self.0 |= reason.bit();
    }

    pub const fn contains(self, reason: CoverageReason) -> bool {
        (self.0 & reason.bit()) != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn iter(self) -> Vec<CoverageReason> {
        CoverageReason::ALL
            .into_iter()
            .filter(|reason| self.contains(*reason))
            .collect()
    }
}

impl Serialize for CoverageReasons {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let reasons = self.iter();
        let mut seq = serializer.serialize_seq(Some(reasons.len()))?;
        for reason in reasons {
            seq.serialize_element(&reason)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for CoverageReasons {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let reasons = Vec::<CoverageReason>::deserialize(deserializer)?;
        let mut set = Self::EMPTY;
        for reason in reasons {
            set.insert(reason);
        }
        Ok(set)
    }
}

mod u128_decimal_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u128, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            String(String),
            U64(u64),
        }
        match Repr::deserialize(deserializer)? {
            Repr::String(text) => text.parse::<u128>().map_err(serde::de::Error::custom),
            Repr::U64(value) => Ok(u128::from(value)),
        }
    }
}

/// Exact reversible per-field accumulator and coverage evidence (no lossy `u64::MAX` saturation).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldCoverage {
    /// Exact checked wide sum of `Reported` values (and non-terminal/legacy lower bounds).
    /// Serialized as a decimal string for exact JSON round-trips above `u64::MAX`.
    #[serde(default, with = "u128_decimal_serde")]
    pub sum: u128,
    #[serde(default)]
    pub reported: u64,
    #[serde(default)]
    pub unknown: u64,
    #[serde(default)]
    pub estimated: u64,
    #[serde(default)]
    pub invalid: u64,
    #[serde(default)]
    pub non_terminal: u64,
    #[serde(default)]
    pub not_applicable: u64,
    #[serde(default)]
    pub legacy_unknown: u64,
    #[serde(default)]
    pub cancelled_before_usage: u64,
    /// True when `sum` cannot be represented as `u64` (or a checked counter/`u128` sum overflowed).
    /// Recomputes back to `false` on retract only when no sticky counter/`u128` overflow occurred.
    #[serde(default)]
    pub overflow: bool,
    /// Sticky flag for counter/`u128`-sum overflows that must not be cleared when `sum <= u64::MAX`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sticky_overflow: bool,
}

impl FieldCoverage {
    pub fn apply_report(
        &mut self,
        report: FieldReport,
        outcome: UsageOutcome,
        terminal: Option<bool>,
    ) {
        match report {
            FieldReport::Reported(value) => {
                self.add_sum(u128::from(value));
                if terminal == Some(false) {
                    self.inc_non_terminal();
                } else {
                    self.inc_reported();
                }
            }
            FieldReport::Estimated(_) => self.inc_estimated(),
            FieldReport::Unreported => {
                if outcome == UsageOutcome::Cancelled {
                    self.inc_cancelled_before_usage();
                } else {
                    self.inc_unknown();
                }
            }
            FieldReport::NotApplicable => self.inc_not_applicable(),
            FieldReport::Invalid(_) => self.inc_invalid(),
        }
    }

    pub fn retract_report(
        &mut self,
        report: FieldReport,
        outcome: UsageOutcome,
        terminal: Option<bool>,
    ) {
        match report {
            FieldReport::Reported(value) => {
                self.sub_sum(u128::from(value));
                if terminal == Some(false) {
                    self.non_terminal = self.non_terminal.saturating_sub(1);
                } else {
                    self.reported = self.reported.saturating_sub(1);
                }
            }
            FieldReport::Estimated(_) => self.estimated = self.estimated.saturating_sub(1),
            FieldReport::Unreported => {
                if outcome == UsageOutcome::Cancelled {
                    self.cancelled_before_usage = self.cancelled_before_usage.saturating_sub(1);
                } else {
                    self.unknown = self.unknown.saturating_sub(1);
                }
            }
            FieldReport::NotApplicable => {
                self.not_applicable = self.not_applicable.saturating_sub(1);
            }
            FieldReport::Invalid(_) => self.invalid = self.invalid.saturating_sub(1),
        }
        self.refresh_overflow();
    }

    /// Record a legacy summary row whose raw per-call field evidence was not retained.
    /// A `None` or zero lower bound never proves a measured zero; `legacy_unknown` prevents
    /// promoting the field to `Complete`.
    pub fn apply_legacy_unknown(&mut self, lower_bound: Option<u64>) {
        if let Some(value) = lower_bound {
            self.add_sum(u128::from(value));
        }
        increment(&mut self.legacy_unknown, &mut self.sticky_overflow);
        self.refresh_overflow();
    }

    /// Reverse a previously applied [`FieldCoverage::apply_legacy_unknown`] contribution.
    pub fn retract_legacy_unknown(&mut self, lower_bound: Option<u64>) {
        if let Some(value) = lower_bound {
            self.sub_sum(u128::from(value));
        }
        self.legacy_unknown = self.legacy_unknown.saturating_sub(1);
        self.refresh_overflow();
    }

    pub fn merge(&mut self, other: &Self) {
        self.add_sum(other.sum);
        for (dst, src) in [
            (&mut self.reported, other.reported),
            (&mut self.unknown, other.unknown),
            (&mut self.estimated, other.estimated),
            (&mut self.invalid, other.invalid),
            (&mut self.non_terminal, other.non_terminal),
            (&mut self.not_applicable, other.not_applicable),
            (&mut self.legacy_unknown, other.legacy_unknown),
            (
                &mut self.cancelled_before_usage,
                other.cancelled_before_usage,
            ),
        ] {
            if let Some(next) = dst.checked_add(src) {
                *dst = next;
            } else {
                self.sticky_overflow = true;
            }
        }
        if other.sticky_overflow || (other.overflow && other.sum <= u128::from(u64::MAX)) {
            self.sticky_overflow = true;
        }
        self.refresh_overflow();
    }

    pub fn unmerge(&mut self, other: &Self) {
        self.sub_sum(other.sum);
        self.reported = self.reported.saturating_sub(other.reported);
        self.unknown = self.unknown.saturating_sub(other.unknown);
        self.estimated = self.estimated.saturating_sub(other.estimated);
        self.invalid = self.invalid.saturating_sub(other.invalid);
        self.non_terminal = self.non_terminal.saturating_sub(other.non_terminal);
        self.not_applicable = self.not_applicable.saturating_sub(other.not_applicable);
        self.legacy_unknown = self.legacy_unknown.saturating_sub(other.legacy_unknown);
        self.cancelled_before_usage = self
            .cancelled_before_usage
            .saturating_sub(other.cancelled_before_usage);
        self.refresh_overflow();
    }

    /// Total applicable measured/expected observations (excludes `not_applicable` and `estimated`).
    pub const fn applicable(&self) -> u64 {
        self.reported
            .saturating_add(self.unknown)
            .saturating_add(self.invalid)
            .saturating_add(self.non_terminal)
            .saturating_add(self.legacy_unknown)
            .saturating_add(self.cancelled_before_usage)
    }

    /// Valid final measured observations (including explicit `0`).
    pub const fn covered(&self) -> u64 {
        self.reported
    }

    /// Returns `(value, overflow)`. Never saturates to `u64::MAX`; on overflow returns `(0, true)`.
    pub const fn known_u64(&self) -> (u64, bool) {
        if self.overflow || self.sum > u64::MAX as u128 {
            (0, true)
        } else {
            (self.sum as u64, false)
        }
    }

    pub const fn completeness(&self, has_admission_gap: bool) -> Completeness {
        let applicable = self.applicable();
        if applicable == 0 {
            return Completeness::Unknown;
        }
        let has_known =
            self.reported > 0 || self.non_terminal > 0 || (self.legacy_unknown > 0 && self.sum > 0);
        if !has_known {
            return Completeness::Unknown;
        }
        let has_unconfirmed = self.unknown > 0
            || self.invalid > 0
            || self.non_terminal > 0
            || self.legacy_unknown > 0
            || self.cancelled_before_usage > 0
            || self.overflow
            || self.sum > u64::MAX as u128
            || has_admission_gap;
        if has_unconfirmed {
            Completeness::Partial
        } else {
            Completeness::Complete
        }
    }

    pub fn reasons(&self, has_admission_gap: bool) -> CoverageReasons {
        let mut reasons = CoverageReasons::EMPTY;
        if self.unknown > 0 {
            reasons.insert(CoverageReason::ProviderUnreported);
        }
        if self.applicable() == 0 && self.not_applicable > 0 {
            reasons.insert(CoverageReason::NotApplicable);
        }
        if self.non_terminal > 0 {
            reasons.insert(CoverageReason::NonTerminal);
        }
        if self.cancelled_before_usage > 0 {
            reasons.insert(CoverageReason::CancelledBeforeUsage);
        }
        if self.invalid > 0 {
            reasons.insert(CoverageReason::Invalid);
        }
        if self.legacy_unknown > 0 {
            reasons.insert(CoverageReason::LegacyUnknown);
        }
        if self.overflow || self.sum > u64::MAX as u128 {
            reasons.insert(CoverageReason::Overflow);
        }
        if has_admission_gap {
            reasons.insert(CoverageReason::LedgerAdmissionGap);
        }
        reasons
    }

    fn add_sum(&mut self, value: u128) {
        if let Some(next) = self.sum.checked_add(value) {
            self.sum = next;
        } else {
            self.sticky_overflow = true;
        }
        self.refresh_overflow();
    }

    fn sub_sum(&mut self, value: u128) {
        self.sum = self.sum.saturating_sub(value);
    }

    fn refresh_overflow(&mut self) {
        // Export overflow clears once `sum <= u64::MAX`, unless a sticky counter/`u128` overflow
        // already occurred.
        self.overflow = self.sticky_overflow || self.sum > u64::MAX as u128;
    }

    fn inc_reported(&mut self) {
        increment(&mut self.reported, &mut self.sticky_overflow);
        self.refresh_overflow();
    }

    fn inc_unknown(&mut self) {
        increment(&mut self.unknown, &mut self.sticky_overflow);
        self.refresh_overflow();
    }

    fn inc_estimated(&mut self) {
        increment(&mut self.estimated, &mut self.sticky_overflow);
        self.refresh_overflow();
    }

    fn inc_invalid(&mut self) {
        increment(&mut self.invalid, &mut self.sticky_overflow);
        self.refresh_overflow();
    }

    fn inc_non_terminal(&mut self) {
        increment(&mut self.non_terminal, &mut self.sticky_overflow);
        self.refresh_overflow();
    }

    fn inc_not_applicable(&mut self) {
        increment(&mut self.not_applicable, &mut self.sticky_overflow);
        self.refresh_overflow();
    }

    fn inc_cancelled_before_usage(&mut self) {
        increment(&mut self.cancelled_before_usage, &mut self.sticky_overflow);
        self.refresh_overflow();
    }
}

/// Bitmask of usage fields explicitly declared applicable by a provider/protocol.
/// Defaults to [`UsageFieldMask::ALL`]; never guess `NotApplicable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageFieldMask(pub u8);

impl UsageFieldMask {
    pub const INPUT: Self = Self(1 << 0);
    pub const OUTPUT: Self = Self(1 << 1);
    pub const TOTAL: Self = Self(1 << 2);
    pub const CACHE_READ: Self = Self(1 << 3);
    pub const CACHE_WRITE: Self = Self(1 << 4);
    pub const REASONING: Self = Self(1 << 5);
    pub const CACHE_PAIR: Self = Self(1 << 6);
    pub const ALL: Self = Self(0b0111_1111);

    pub const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0
    }
}

impl Default for UsageFieldMask {
    fn default() -> Self {
        Self::ALL
    }
}

/// Same-receipt cache ratio pair classification. Non-terminal and invalid pairs never enter the
/// final trusted ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CachePairReport {
    Valid { input_tokens: u64, read_tokens: u64 },
    NonTerminal { input_tokens: u64, read_tokens: u64 },
    Unreported,
    NotApplicable,
    Invalid(FieldInvalidReason),
}

/// Normalized per-field evidence for a single receipt/observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldReports {
    pub input: FieldReport,
    pub output: FieldReport,
    pub total: FieldReport,
    pub cache_read: FieldReport,
    pub cache_write: FieldReport,
    pub reasoning: FieldReport,
    pub cache_pair: CachePairReport,
    /// `Some(tokens)` only when `total` is valid and the observation is not explicitly non-terminal.
    pub context_tokens: Option<u64>,
}

/// Per-field accumulators embedded inside [`UsageDiagnostics`] and shared between Core SDK and
/// Studio usage accounting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageFieldCoverages {
    #[serde(default)]
    pub input: FieldCoverage,
    #[serde(default)]
    pub output: FieldCoverage,
    #[serde(default)]
    pub total: FieldCoverage,
    #[serde(default)]
    pub cache_read: FieldCoverage,
    #[serde(default)]
    pub cache_write: FieldCoverage,
    #[serde(default)]
    pub reasoning: FieldCoverage,
}

impl UsageFieldCoverages {
    pub fn apply_reports(
        &mut self,
        reports: &FieldReports,
        outcome: UsageOutcome,
        terminal: Option<bool>,
    ) {
        self.input.apply_report(reports.input, outcome, terminal);
        self.output.apply_report(reports.output, outcome, terminal);
        self.total.apply_report(reports.total, outcome, terminal);
        self.cache_read
            .apply_report(reports.cache_read, outcome, terminal);
        self.cache_write
            .apply_report(reports.cache_write, outcome, terminal);
        self.reasoning
            .apply_report(reports.reasoning, outcome, terminal);
    }

    pub fn retract_reports(
        &mut self,
        reports: &FieldReports,
        outcome: UsageOutcome,
        terminal: Option<bool>,
    ) {
        self.input.retract_report(reports.input, outcome, terminal);
        self.output
            .retract_report(reports.output, outcome, terminal);
        self.total.retract_report(reports.total, outcome, terminal);
        self.cache_read
            .retract_report(reports.cache_read, outcome, terminal);
        self.cache_write
            .retract_report(reports.cache_write, outcome, terminal);
        self.reasoning
            .retract_report(reports.reasoning, outcome, terminal);
    }

    pub fn has_overflow(&self) -> bool {
        self.input.overflow
            || self.output.overflow
            || self.total.overflow
            || self.cache_read.overflow
            || self.cache_write.overflow
            || self.reasoning.overflow
    }
}

/// Normalize one raw [`ModelUsage`] observation into isolated per-field reports.
///
/// Missing `cache_read`, `cache_write`, or `reasoning` never contaminates `input` or `output`.
/// Contradictory `total` invalidates only `total` (and clears `context_tokens`).
/// Contradictory `cache_read + cache_write > input` invalidates only `cache_pair`.
/// `reasoning > output` invalidates only `reasoning`.
/// Non-terminal samples (`terminal == Some(false)`) keep their lower-bound sums without entering
/// trusted `context_tokens` or the final `cache_pair` ratio.
pub fn normalize_field_reports(
    usage: &ModelUsage,
    _outcome: UsageOutcome,
    terminal: Option<bool>,
    applicable_mask: UsageFieldMask,
) -> FieldReports {
    let input = if !applicable_mask.contains(UsageFieldMask::INPUT) {
        FieldReport::NotApplicable
    } else {
        usage
            .input_tokens
            .map_or(FieldReport::Unreported, FieldReport::Reported)
    };
    let output = if !applicable_mask.contains(UsageFieldMask::OUTPUT) {
        FieldReport::NotApplicable
    } else {
        usage
            .output_tokens
            .map_or(FieldReport::Unreported, FieldReport::Reported)
    };
    let reasoning = if !applicable_mask.contains(UsageFieldMask::REASONING) {
        FieldReport::NotApplicable
    } else {
        match usage.reasoning_tokens {
            None => FieldReport::Unreported,
            Some(reasoning) if usage.output_tokens.is_some_and(|output| reasoning > output) => {
                FieldReport::Invalid(FieldInvalidReason::Inconsistent)
            }
            Some(reasoning) => FieldReport::Reported(reasoning),
        }
    };
    let cache_read = if !applicable_mask.contains(UsageFieldMask::CACHE_READ) {
        FieldReport::NotApplicable
    } else {
        usage
            .cache_read_tokens
            .map_or(FieldReport::Unreported, FieldReport::Reported)
    };
    let cache_write = if !applicable_mask.contains(UsageFieldMask::CACHE_WRITE) {
        FieldReport::NotApplicable
    } else {
        usage
            .cache_write_tokens
            .map_or(FieldReport::Unreported, FieldReport::Reported)
    };
    let is_non_terminal = terminal == Some(false);
    let (total, context_tokens) = if !applicable_mask.contains(UsageFieldMask::TOTAL) {
        (FieldReport::NotApplicable, None)
    } else if let (Some(input_v), Some(output_v)) = (usage.input_tokens, usage.output_tokens) {
        match input_v.checked_add(output_v) {
            None => (FieldReport::Invalid(FieldInvalidReason::Overflow), None),
            Some(derived) => {
                if usage.total_tokens.is_some_and(|total| total != derived) {
                    (FieldReport::Invalid(FieldInvalidReason::Inconsistent), None)
                } else {
                    let value = usage.total_tokens.unwrap_or(derived);
                    (
                        FieldReport::Reported(value),
                        (!is_non_terminal).then_some(value),
                    )
                }
            }
        }
    } else {
        match usage.total_tokens {
            Some(value) => (
                FieldReport::Reported(value),
                (!is_non_terminal).then_some(value),
            ),
            None => (FieldReport::Unreported, None),
        }
    };
    let cache_pair = if !applicable_mask.contains(UsageFieldMask::CACHE_PAIR) {
        CachePairReport::NotApplicable
    } else if let Some(input_v) = usage.input_tokens {
        let cached_sum = usage
            .cache_read_tokens
            .unwrap_or(0)
            .checked_add(usage.cache_write_tokens.unwrap_or(0));
        match cached_sum {
            None => CachePairReport::Invalid(FieldInvalidReason::Overflow),
            Some(sum) if sum > input_v => {
                CachePairReport::Invalid(FieldInvalidReason::Inconsistent)
            }
            Some(_) => match usage.cache_read_tokens {
                Some(read_v) if is_non_terminal => CachePairReport::NonTerminal {
                    input_tokens: input_v,
                    read_tokens: read_v,
                },
                Some(read_v) => CachePairReport::Valid {
                    input_tokens: input_v,
                    read_tokens: read_v,
                },
                None => CachePairReport::Unreported,
            },
        }
    } else {
        CachePairReport::Unreported
    };

    FieldReports {
        input,
        output,
        total,
        cache_read,
        cache_write,
        reasoning,
        cache_pair,
        context_tokens,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageDiagnostics {
    pub incomplete_calls: u64,
    pub missing_calls: u64,
    pub partial_calls: u64,
    pub invalid_calls: u64,
    pub overflow_calls: u64,
    pub by_outcome: Vec<UsageOutcomeCount>,
    /// Bounded opaque categories, not an unbounded dimension supplied by a provider.
    pub by_purpose: Vec<UsagePurposeCount>,
    pub other_purpose_calls: u64,
    pub by_issue: Vec<UsageIssueCount>,
    pub recent_gaps: Vec<UsageObservation>,
    /// Old totals/flags are retained without inventing missing counts or invocation identities.
    pub legacy_unknown: bool,
    pub legacy_incomplete: bool,
    pub counts_overflowed: bool,
    #[serde(default)]
    pub field_coverage: UsageFieldCoverages,
}

/// Derived observations, distinct from the original report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageAnalysis {
    pub status: UsageStatus,
    pub total_tokens: Option<u64>,
    pub context_tokens: Option<u64>,
    pub cache_sample: Option<(u64, u64)>,
    pub issues: Vec<UsageIssue>,
}

impl UsageAnalysis {
    pub fn is_complete(&self) -> bool {
        self.status == UsageStatus::Reported && self.cache_sample.is_some()
    }
}

/// Analyze counters without overwriting vendor totals, missing fields or explicit zero.
pub fn analyze_usage(usage: &ModelUsage) -> UsageAnalysis {
    let mut issues = Vec::new();
    for (field, value) in [
        (UsageField::Input, usage.input_tokens),
        (UsageField::Output, usage.output_tokens),
        (UsageField::CacheRead, usage.cache_read_tokens),
    ] {
        if value.is_none() {
            issues.push(UsageIssue {
                field,
                reason: UsageIssueReason::Unreported,
            });
        }
    }
    let derived_total = usage
        .input_tokens
        .zip(usage.output_tokens)
        .and_then(|(input, output)| input.checked_add(output));
    if usage.input_tokens.is_some() && usage.output_tokens.is_some() {
        if derived_total.is_none() {
            issues.push(UsageIssue {
                field: UsageField::Total,
                reason: UsageIssueReason::Overflow,
            });
        } else if usage
            .total_tokens
            .is_some_and(|total| Some(total) != derived_total)
        {
            issues.push(UsageIssue {
                field: UsageField::Total,
                reason: UsageIssueReason::Inconsistent,
            });
        }
    }
    let cache_valid = usage.input_tokens.is_none_or(|input| {
        usage
            .cache_read_tokens
            .unwrap_or(0)
            .checked_add(usage.cache_write_tokens.unwrap_or(0))
            .is_some_and(|cached| cached <= input)
    });
    if !cache_valid {
        issues.push(UsageIssue {
            field: UsageField::CachePair,
            reason: UsageIssueReason::Inconsistent,
        });
    }
    if usage
        .output_tokens
        .zip(usage.reasoning_tokens)
        .is_some_and(|(output, reasoning)| reasoning > output)
    {
        issues.push(UsageIssue {
            field: UsageField::Reasoning,
            reason: UsageIssueReason::Inconsistent,
        });
    }
    let invalid = issues
        .iter()
        .any(|issue| issue.reason != UsageIssueReason::Unreported);
    let status = if invalid {
        UsageStatus::Invalid
    } else if usage == &ModelUsage::default() {
        UsageStatus::Missing
    } else if usage.input_tokens.is_some() && usage.output_tokens.is_some() {
        UsageStatus::Reported
    } else {
        UsageStatus::Partial
    };
    let total_tokens = usage.total_tokens.or(derived_total);
    UsageAnalysis {
        status,
        total_tokens,
        context_tokens: (!invalid).then_some(total_tokens).flatten(),
        cache_sample: usage
            .input_tokens
            .zip(usage.cache_read_tokens)
            .filter(|_| cache_valid),
        issues,
    }
}

impl UsageDiagnostics {
    #[doc(hidden)]
    pub fn record(&mut self, observation: UsageObservation) {
        let incomplete = !observation.issues.is_empty();
        for (counter, active) in [
            (&mut self.incomplete_calls, incomplete),
            (
                &mut self.missing_calls,
                observation.status == UsageStatus::Missing,
            ),
            (
                &mut self.partial_calls,
                observation.status == UsageStatus::Partial,
            ),
            (
                &mut self.invalid_calls,
                observation.status == UsageStatus::Invalid,
            ),
            (
                &mut self.overflow_calls,
                observation
                    .issues
                    .iter()
                    .any(|issue| issue.reason == UsageIssueReason::Overflow),
            ),
        ] {
            if active {
                increment(counter, &mut self.counts_overflowed);
            }
        }
        if let Some(row) = self
            .by_outcome
            .iter_mut()
            .find(|row| row.outcome == observation.source.outcome)
        {
            increment(&mut row.calls, &mut self.counts_overflowed);
            if incomplete {
                increment(&mut row.incomplete_calls, &mut self.counts_overflowed);
            }
        } else {
            self.by_outcome.push(UsageOutcomeCount {
                outcome: observation.source.outcome,
                calls: 1,
                incomplete_calls: u64::from(incomplete),
            });
        }
        if let Some(row) = self
            .by_purpose
            .iter_mut()
            .find(|row| row.purpose == observation.source.purpose)
        {
            increment(&mut row.calls, &mut self.counts_overflowed);
            if incomplete {
                increment(&mut row.incomplete_calls, &mut self.counts_overflowed);
            }
        } else if self.by_purpose.len() < USAGE_PURPOSE_LIMIT {
            self.by_purpose.push(UsagePurposeCount {
                purpose: observation.source.purpose.clone(),
                calls: 1,
                incomplete_calls: u64::from(incomplete),
            });
        } else {
            increment(&mut self.other_purpose_calls, &mut self.counts_overflowed);
        }
        for issue in &observation.issues {
            if let Some(row) = self.by_issue.iter_mut().find(|row| row.issue == *issue) {
                increment(&mut row.calls, &mut self.counts_overflowed);
            } else {
                self.by_issue.push(UsageIssueCount {
                    issue: *issue,
                    calls: 1,
                });
            }
        }
        if incomplete {
            self.recent_gaps.push(observation);
            if self.recent_gaps.len() > RECENT_USAGE_GAP_LIMIT {
                self.recent_gaps.remove(0);
            }
        }
    }
}

fn increment(counter: &mut u64, overflowed: &mut bool) {
    if let Some(next) = counter.checked_add(1) {
        *counter = next;
    } else {
        *overflowed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(
        input: Option<u64>,
        output: Option<u64>,
        total: Option<u64>,
        cache_read: Option<u64>,
        cache_write: Option<u64>,
        reasoning: Option<u64>,
    ) -> ModelUsage {
        ModelUsage {
            input_tokens: input,
            output_tokens: output,
            total_tokens: total,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            reasoning_tokens: reasoning,
        }
    }

    #[test]
    fn missing_cache_read_never_contaminates_input_output_or_reasoning() {
        let sample = usage(Some(100), Some(20), None, None, None, Some(5));
        let reports = normalize_field_reports(
            &sample,
            UsageOutcome::Succeeded,
            Some(true),
            UsageFieldMask::ALL,
        );
        let mut coverages = UsageFieldCoverages::default();
        coverages.apply_reports(&reports, UsageOutcome::Succeeded, Some(true));

        assert_eq!(coverages.input.known_u64(), (100, false));
        assert_eq!(coverages.input.completeness(false), Completeness::Complete);
        assert_eq!(
            (coverages.input.covered(), coverages.input.applicable()),
            (1, 1)
        );
        assert!(coverages.input.reasons(false).is_empty());

        assert_eq!(coverages.output.known_u64(), (20, false));
        assert_eq!(coverages.output.completeness(false), Completeness::Complete);

        assert_eq!(coverages.reasoning.known_u64(), (5, false));
        assert_eq!(
            coverages.reasoning.completeness(false),
            Completeness::Complete
        );

        assert_eq!(
            coverages.cache_read.completeness(false),
            Completeness::Unknown
        );
        assert_eq!(
            (
                coverages.cache_read.covered(),
                coverages.cache_read.applicable()
            ),
            (0, 1)
        );
        assert_eq!(
            coverages.cache_read.reasons(false).iter(),
            vec![CoverageReason::ProviderUnreported]
        );
        assert_eq!(reports.cache_pair, CachePairReport::Unreported);
    }

    #[test]
    fn reasoning_none_is_unknown_while_explicit_zero_is_complete_zero() {
        let omitted = usage(Some(50), Some(10), None, None, None, None);
        let explicit_zero = usage(Some(50), Some(10), None, None, None, Some(0));

        let mut all_none = UsageFieldCoverages::default();
        for _ in 0..2 {
            let r = normalize_field_reports(
                &omitted,
                UsageOutcome::Succeeded,
                Some(true),
                UsageFieldMask::ALL,
            );
            all_none.apply_reports(&r, UsageOutcome::Succeeded, Some(true));
        }
        assert_eq!(
            all_none.reasoning.completeness(false),
            Completeness::Unknown
        );
        assert_eq!(
            (
                all_none.reasoning.covered(),
                all_none.reasoning.applicable()
            ),
            (0, 2)
        );
        assert_eq!(
            all_none.reasoning.reasons(false).iter(),
            vec![CoverageReason::ProviderUnreported]
        );

        let mut zero_only = UsageFieldCoverages::default();
        let r_zero = normalize_field_reports(
            &explicit_zero,
            UsageOutcome::Succeeded,
            Some(true),
            UsageFieldMask::ALL,
        );
        zero_only.apply_reports(&r_zero, UsageOutcome::Succeeded, Some(true));
        assert_eq!(zero_only.reasoning.known_u64(), (0, false));
        assert_eq!(
            zero_only.reasoning.completeness(false),
            Completeness::Complete
        );
        assert_eq!(
            (
                zero_only.reasoning.covered(),
                zero_only.reasoning.applicable()
            ),
            (1, 1)
        );
        assert!(zero_only.reasoning.reasons(false).is_empty());

        let mut mixed = UsageFieldCoverages::default();
        let r_none = normalize_field_reports(
            &omitted,
            UsageOutcome::Succeeded,
            Some(true),
            UsageFieldMask::ALL,
        );
        mixed.apply_reports(&r_none, UsageOutcome::Succeeded, Some(true));
        mixed.apply_reports(&r_zero, UsageOutcome::Succeeded, Some(true));
        assert_eq!(mixed.reasoning.known_u64(), (0, false));
        assert_eq!(mixed.reasoning.completeness(false), Completeness::Partial);
        assert_eq!(
            (mixed.reasoning.covered(), mixed.reasoning.applicable()),
            (1, 2)
        );
        assert_eq!(
            mixed.reasoning.reasons(false).iter(),
            vec![CoverageReason::ProviderUnreported]
        );
    }

    #[test]
    fn non_terminal_and_cancelled_before_usage_track_distinct_reasons() {
        let partial = usage(Some(100), Some(20), Some(120), Some(80), None, None);
        let r_nt = normalize_field_reports(
            &partial,
            UsageOutcome::Succeeded,
            Some(false),
            UsageFieldMask::ALL,
        );
        assert_eq!(r_nt.context_tokens, None);
        assert_eq!(
            r_nt.cache_pair,
            CachePairReport::NonTerminal {
                input_tokens: 100,
                read_tokens: 80
            }
        );

        let mut cov = UsageFieldCoverages::default();
        cov.apply_reports(&r_nt, UsageOutcome::Succeeded, Some(false));
        assert_eq!(cov.input.known_u64(), (100, false));
        assert_eq!(cov.input.non_terminal, 1);
        assert_eq!(cov.input.covered(), 0);
        assert_eq!(cov.input.applicable(), 1);
        assert_eq!(cov.input.completeness(false), Completeness::Partial);
        assert_eq!(
            cov.input.reasons(false).iter(),
            vec![CoverageReason::NonTerminal]
        );

        let cancelled = usage(None, None, None, None, None, None);
        let r_cancel = normalize_field_reports(
            &cancelled,
            UsageOutcome::Cancelled,
            Some(true),
            UsageFieldMask::ALL,
        );
        cov.apply_reports(&r_cancel, UsageOutcome::Cancelled, Some(true));
        assert_eq!(cov.input.cancelled_before_usage, 1);
        assert_eq!(cov.input.unknown, 0);
        assert_eq!(
            cov.input.reasons(false).iter(),
            vec![
                CoverageReason::NonTerminal,
                CoverageReason::CancelledBeforeUsage
            ]
        );

        cov.retract_reports(&r_cancel, UsageOutcome::Cancelled, Some(true));
        cov.retract_reports(&r_nt, UsageOutcome::Succeeded, Some(false));
        assert_eq!(cov, UsageFieldCoverages::default());
    }

    #[test]
    fn invalid_total_cache_pair_reasoning_and_total_only_are_isolated() {
        let bad_total = usage(Some(100), Some(20), Some(999), None, None, None);
        let r_total = normalize_field_reports(
            &bad_total,
            UsageOutcome::Succeeded,
            Some(true),
            UsageFieldMask::ALL,
        );
        assert_eq!(r_total.input, FieldReport::Reported(100));
        assert_eq!(r_total.output, FieldReport::Reported(20));
        assert_eq!(
            r_total.total,
            FieldReport::Invalid(FieldInvalidReason::Inconsistent)
        );
        assert_eq!(r_total.context_tokens, None);

        let bad_cache = usage(Some(100), Some(20), Some(120), Some(120), None, None);
        let r_cache = normalize_field_reports(
            &bad_cache,
            UsageOutcome::Succeeded,
            Some(true),
            UsageFieldMask::ALL,
        );
        assert_eq!(r_cache.input, FieldReport::Reported(100));
        assert_eq!(r_cache.output, FieldReport::Reported(20));
        assert_eq!(
            r_cache.cache_pair,
            CachePairReport::Invalid(FieldInvalidReason::Inconsistent)
        );

        let bad_cache_sum = usage(Some(100), Some(20), Some(120), Some(60), Some(50), None);
        let r_cache_sum = normalize_field_reports(
            &bad_cache_sum,
            UsageOutcome::Succeeded,
            Some(true),
            UsageFieldMask::ALL,
        );
        assert_eq!(
            r_cache_sum.cache_pair,
            CachePairReport::Invalid(FieldInvalidReason::Inconsistent)
        );

        let bad_reasoning = usage(Some(100), Some(20), Some(120), None, None, Some(25));
        let r_reasoning = normalize_field_reports(
            &bad_reasoning,
            UsageOutcome::Succeeded,
            Some(true),
            UsageFieldMask::ALL,
        );
        assert_eq!(r_reasoning.output, FieldReport::Reported(20));
        assert_eq!(
            r_reasoning.reasoning,
            FieldReport::Invalid(FieldInvalidReason::Inconsistent)
        );

        let total_only = usage(None, None, Some(120), None, None, None);
        let r_only = normalize_field_reports(
            &total_only,
            UsageOutcome::Succeeded,
            Some(true),
            UsageFieldMask::ALL,
        );
        assert_eq!(r_only.total, FieldReport::Reported(120));
        assert_eq!(r_only.input, FieldReport::Unreported);
        assert_eq!(r_only.output, FieldReport::Unreported);
        assert_eq!(r_only.context_tokens, Some(120));

        let no_write = usage(Some(100), Some(20), Some(120), Some(80), None, None);
        let r_nw = normalize_field_reports(
            &no_write,
            UsageOutcome::Succeeded,
            Some(true),
            UsageFieldMask::ALL,
        );
        assert_eq!(
            r_nw.cache_pair,
            CachePairReport::Valid {
                input_tokens: 100,
                read_tokens: 80
            }
        );
    }

    #[test]
    fn overflow_never_saturates_and_recovers_on_retract() {
        let mut cov = FieldCoverage::default();
        cov.apply_report(
            FieldReport::Reported(u64::MAX),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert_eq!(cov.known_u64(), (u64::MAX, false));
        assert_eq!(cov.completeness(false), Completeness::Complete);

        cov.apply_report(
            FieldReport::Reported(1),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert_eq!(cov.sum, u128::from(u64::MAX) + 1);
        assert!(cov.overflow);
        assert_eq!(cov.known_u64(), (0, true));
        assert_eq!(cov.completeness(false), Completeness::Partial);
        assert_eq!(cov.reasons(false).iter(), vec![CoverageReason::Overflow]);

        // JSON round-trip preserves exact u128 sum above u64::MAX.
        let json = serde_json::to_string(&cov).unwrap();
        let restored: FieldCoverage = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, cov);

        cov.retract_report(
            FieldReport::Reported(1),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert_eq!(cov.sum, u128::from(u64::MAX));
        assert!(!cov.overflow);
        assert_eq!(cov.known_u64(), (u64::MAX, false));
        assert_eq!(cov.completeness(false), Completeness::Complete);
        assert!(cov.reasons(false).is_empty());
    }

    #[test]
    fn admission_gap_and_not_applicable_and_legacy_unknown_semantics() {
        let mut cov = FieldCoverage::default();
        cov.apply_report(
            FieldReport::Reported(42),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert_eq!(cov.completeness(true), Completeness::Partial);
        assert_eq!(cov.known_u64(), (42, false));
        assert_eq!(
            cov.reasons(true).iter(),
            vec![CoverageReason::LedgerAdmissionGap]
        );

        let mut na = FieldCoverage::default();
        na.apply_report(
            FieldReport::NotApplicable,
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert_eq!(na.applicable(), 0);
        assert_eq!(na.completeness(false), Completeness::Unknown);
        assert_eq!(
            na.reasons(false).iter(),
            vec![CoverageReason::NotApplicable]
        );

        na.apply_report(
            FieldReport::Reported(0),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert_eq!(na.applicable(), 1);
        assert_eq!(na.completeness(false), Completeness::Complete);
        assert!(na.reasons(false).is_empty());

        let mut legacy_zero = FieldCoverage::default();
        legacy_zero.apply_legacy_unknown(Some(0));
        assert_eq!(legacy_zero.completeness(false), Completeness::Unknown);
        assert_eq!(
            legacy_zero.reasons(false).iter(),
            vec![CoverageReason::LegacyUnknown]
        );

        let mut legacy_pos = FieldCoverage::default();
        legacy_pos.apply_legacy_unknown(Some(500));
        assert_eq!(legacy_pos.completeness(false), Completeness::Partial);
        assert_eq!(legacy_pos.known_u64(), (500, false));
        assert_eq!(
            legacy_pos.reasons(false).iter(),
            vec![CoverageReason::LegacyUnknown]
        );

        legacy_pos.retract_legacy_unknown(Some(500));
        assert_eq!(legacy_pos, FieldCoverage::default());
    }

    #[test]
    fn coverage_reasons_serde_as_camel_case_array_and_reversible_merge() {
        let mut reasons = CoverageReasons::EMPTY;
        reasons.insert(CoverageReason::LedgerAdmissionGap);
        reasons.insert(CoverageReason::ProviderUnreported);
        let json = serde_json::to_string(&reasons).unwrap();
        assert_eq!(json, r#"["providerUnreported","ledgerAdmissionGap"]"#);
        let decoded: CoverageReasons = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, reasons);

        let samples = [
            (
                FieldReport::Reported(100),
                UsageOutcome::Succeeded,
                Some(true),
            ),
            (
                FieldReport::Reported(50),
                UsageOutcome::Succeeded,
                Some(false),
            ),
            (FieldReport::Unreported, UsageOutcome::Cancelled, Some(true)),
            (FieldReport::Unreported, UsageOutcome::Succeeded, Some(true)),
            (
                FieldReport::Invalid(FieldInvalidReason::Inconsistent),
                UsageOutcome::Succeeded,
                Some(true),
            ),
            (
                FieldReport::Estimated(99),
                UsageOutcome::Succeeded,
                Some(true),
            ),
            (
                FieldReport::NotApplicable,
                UsageOutcome::Succeeded,
                Some(true),
            ),
        ];
        let mut acc = FieldCoverage::default();
        let mut batch = FieldCoverage::default();
        for (idx, (report, outcome, terminal)) in samples.iter().enumerate() {
            acc.apply_report(*report, *outcome, *terminal);
            if idx % 2 == 0 {
                batch.apply_report(*report, *outcome, *terminal);
            }
        }
        assert_eq!(acc.estimated, 1);
        assert_eq!(acc.sum, 150);
        acc.unmerge(&batch);
        let mut expected = FieldCoverage::default();
        for (idx, (report, outcome, terminal)) in samples.iter().enumerate() {
            if idx % 2 != 0 {
                expected.apply_report(*report, *outcome, *terminal);
            }
        }
        assert_eq!(acc, expected);
        acc.merge(&batch);
        for (report, outcome, terminal) in samples.iter() {
            acc.retract_report(*report, *outcome, *terminal);
        }
        assert_eq!(acc, FieldCoverage::default());
    }

    #[test]
    fn sticky_counter_and_u128_overflow_survive_refresh_retract_and_merge() {
        // u64 counter overflow with sum <= u64::MAX must stay overflowed after retract/merge.
        let mut counter_ov = FieldCoverage {
            sum: 10,
            reported: u64::MAX,
            ..FieldCoverage::default()
        };
        counter_ov.apply_report(
            FieldReport::Reported(5),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert!(counter_ov.overflow);
        assert_eq!(counter_ov.known_u64(), (0, true));
        assert_eq!(counter_ov.completeness(false), Completeness::Partial);
        assert_eq!(
            counter_ov.reasons(false).iter(),
            vec![CoverageReason::Overflow]
        );

        // Retracting brings sum well under u64::MAX, but lost counter precision stays sticky.
        counter_ov.retract_report(
            FieldReport::Reported(5),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert!(counter_ov.overflow);
        assert_eq!(counter_ov.known_u64(), (0, true));

        let mut merged = FieldCoverage::default();
        merged.merge(&counter_ov);
        assert!(merged.overflow);
        let json = serde_json::to_string(&counter_ov).unwrap();
        let restored: FieldCoverage = serde_json::from_str(&json).unwrap();
        assert!(restored.overflow);

        // Merging a plain JSON-deserialized non-export overflow flag (sum <= u64::MAX, overflow: true)
        // also stays sticky.
        let external: FieldCoverage =
            serde_json::from_str(r#"{"sum":"10","reported":1,"overflow":true}"#).unwrap();
        let mut dst = FieldCoverage::default();
        dst.merge(&external);
        assert!(dst.overflow);
        dst.retract_report(
            FieldReport::Reported(1),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert!(dst.overflow);

        // u128 sum overflow stays sticky too.
        let mut wide_ov = FieldCoverage {
            sum: u128::MAX,
            reported: 1,
            ..FieldCoverage::default()
        };
        wide_ov.apply_report(
            FieldReport::Reported(1),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert!(wide_ov.overflow);
        wide_ov.retract_report(
            FieldReport::Reported(1),
            UsageOutcome::Succeeded,
            Some(true),
        );
        assert!(wide_ov.overflow);
    }
}
