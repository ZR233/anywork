//! Thin typed consumption of the current host review projection and public history.
use super::{flow::require, wire::*};
use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Disposition {
    Approved,
    NeedsChanges,
    Inconclusive,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Review {
    #[serde(deserialize_with = "required_option")]
    pub target: Option<Target>,
    pub disposition: Disposition,
    pub summary: String,
    #[serde(deserialize_with = "required_option")]
    pub reviewed_version: Option<String>,
    #[serde(deserialize_with = "required_option")]
    pub reason: Option<ConclusionReason>,
    pub full_report: Location,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Target {
    pub agent_id: String,
    pub feedback: Option<Feedback>,
    pub baseline: Option<Baseline>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Feedback {
    ToExecutor,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Baseline {
    pub turn_id: String,
    #[serde(deserialize_with = "required_option")]
    pub input_id: Option<String>,
    pub terminal_sequence: u64,
    pub message_sequence: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Location {
    pub agent_id: String,
    pub turn_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ConclusionReason {
    MissingConclusion,
    AbnormalTerminal,
    UnsettledWork,
    InvalidFrozenBinding,
}

// Required nullable fields must be present. Serde's ordinary Option handling
// otherwise turns a missing producer field into a successful None.
pub(super) fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

/// Compact context representation parsed from `[review_report]` header + summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompactReview {
    pub target_agent_id: Option<String>,
    pub disposition: Disposition,
    pub summary: String,
    pub reviewed_version: Option<String>,
    pub reason: Option<ConclusionReason>,
    pub full_report: Location,
}

pub(super) fn parse_disposition(value: &str) -> Result<Disposition> {
    match value {
        "approved" => Ok(Disposition::Approved),
        "needsChanges" => Ok(Disposition::NeedsChanges),
        "inconclusive" => Ok(Disposition::Inconclusive),
        other => anyhow::bail!("unknown review disposition token: {other}"),
    }
}

pub(super) fn parse_reason(value: &str) -> Result<ConclusionReason> {
    match value {
        "missingConclusion" => Ok(ConclusionReason::MissingConclusion),
        "abnormalTerminal" => Ok(ConclusionReason::AbnormalTerminal),
        "unsettledWork" => Ok(ConclusionReason::UnsettledWork),
        "invalidFrozenBinding" => Ok(ConclusionReason::InvalidFrozenBinding),
        other => anyhow::bail!("unknown review conclusion reason token: {other}"),
    }
}

impl CompactReview {
    pub fn require_valid(&self, report: &Report) -> Result<()> {
        require(
            self.full_report.agent_id == report.child_id
                && self.full_report.turn_id == report.turn_id
                && report.message == self.summary
                && report.last_tool.is_none()
                && !self.summary.trim().is_empty()
                && self.summary.chars().count() <= 512
                && if self.reason.is_some() {
                    self.disposition == Disposition::Inconclusive
                } else {
                    self.reviewed_version.as_ref().is_some_and(|version| {
                        !version.trim().is_empty() && version.chars().count() <= 2048
                    })
                },
            "compact review lost its identity/summary/full-history location",
        )
    }

    pub fn require_legacy(&self, summary: &str, report: &Report) -> Result<()> {
        self.require_valid(report)?;
        let expected = match summary {
            "delegation independent review: changes requested" => Disposition::NeedsChanges,
            "delegation independent review: approved"
            | "delegation recovery independent review: approved" => Disposition::Approved,
            _ => anyhow::bail!("unknown legacy review expectation"),
        };
        let target_agent_id = self
            .target_agent_id
            .as_deref()
            .context("legacy review lost its frozen target")?;
        require(
            self.summary == summary
                && self.disposition == expected
                && self.reason.is_none()
                && self
                    .reviewed_version
                    .as_ref()
                    .is_some_and(|version| version.starts_with("work/review-surface.txt sha256:"))
                && self.full_report.agent_id == report.child_id
                && self.full_report.turn_id == report.turn_id
                && !target_agent_id.is_empty(),
            "legacy journey did not receive its real typed review conclusion/version/identity",
        )
    }
}

impl Review {
    pub fn require_valid(&self, fact: &TurnReportFact) -> Result<()> {
        require(
            self.full_report.agent_id == fact.child_id
                && self.full_report.turn_id == fact.turn_id
                && fact.message == self.summary
                && fact.last_tool.is_none()
                && !self.summary.trim().is_empty()
                && self.summary.chars().count() <= 512
                && if self.reason.is_some() {
                    self.disposition == Disposition::Inconclusive
                } else {
                    self.reviewed_version.as_ref().is_some_and(|version| {
                        !version.trim().is_empty() && version.chars().count() <= 2048
                    })
                },
            "compact review lost its identity/summary/full-history location",
        )
    }

    pub fn require_binding(&self, fact: &TurnReportFact, target: &Spawn) -> Result<&Baseline> {
        self.require_valid(fact)?;
        let binding = self
            .target
            .as_ref()
            .context("review has no frozen target")?;
        require(
            binding.agent_id == target.agent_id,
            "review targeted another executor",
        )?;
        let baseline = binding
            .baseline
            .as_ref()
            .context("review lacks frozen baseline")?;
        require(
            !baseline.turn_id.is_empty() && baseline.terminal_sequence > 0,
            "review lacks committed target baseline identity",
        )?;
        Ok(baseline)
    }
}

pub(super) fn terminal_turn<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Turn, D::Error> {
    Turn::deserialize(deserializer)
}
