//! 供应商差异只选择领域策略；进程、SDK、认证和关闭始终走账户所有者。
use crate::{AcpAuthAction, AcpUsageState};

use crate::config::{AcpLaunch, AcpProvider, AcpServiceDefinition};

pub(in crate::studio::runtime) mod agy_cli;
mod antigravity;

#[derive(Clone, Copy)]
pub(super) enum AcpAgentStrategy {
    Generic,
    Antigravity,
    AgyCli,
}

/// 单个额度桶在显示舍入之前的原始可用性状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BucketQuotaStatus {
    Exhausted { next_reset_at: Option<i64> },
    Remaining,
    Unknown,
    Disabled,
}

/// 一次已成功解析的额度报告对账号整体可用性的判定。
///
/// 不从模型组显示名猜测 `model_id`：部分组耗尽不影响别组，仅当所有非全停用组均确认耗尽时
/// 才产生 [`Self::AllExhausted`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuotaReportVerdict {
    AllExhausted { next_reset_at: Option<i64> },
    HasRemaining,
    Indeterminate,
}

/// 额度报告解析结果：展示观察与舍入前的精确耗尽证据同源产生。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedUsageReport {
    pub(super) state: AcpUsageState,
    groups_status: Vec<Vec<BucketQuotaStatus>>,
}

impl ParsedUsageReport {
    pub(super) fn without_evidence(state: AcpUsageState) -> Self {
        Self {
            state,
            groups_status: Vec::new(),
        }
    }

    pub(super) fn with_evidence(
        state: AcpUsageState,
        groups_status: Vec<Vec<BucketQuotaStatus>>,
    ) -> Self {
        Self {
            state,
            groups_status,
        }
    }

    pub(super) fn verdict_at(&self, checked_at: i64) -> Option<QuotaReportVerdict> {
        matches!(self.state, AcpUsageState::Ready { .. })
            .then(|| evaluate_report_verdict(&self.groups_status, checked_at))
    }
}

/// 由舍入前的逐组桶状态推导整户限制裁决。
///
/// - 空组（如 `No active bucket limits`）视为 `Indeterminate`，既不视为停用也不视为耗尽；
/// - 非空且全部桶均为 `Disabled` 的组跳过，不参与适用组判断；
/// - 组内任一桶确认耗尽则该组耗尽，其恢复取已耗尽桶未来重置时间（`> checked_at`）的最大值；
/// - 跨组若任一适用组有确认正余量则为 [`QuotaReportVerdict::HasRemaining`]；
/// - 否则若存在 `Indeterminate` 组则为 [`QuotaReportVerdict::Indeterminate`]；
/// - 否则至少有一个适用组且全部耗尽，仅当每个已耗尽组都有未来重置时间时才给出最小值。
pub(super) fn evaluate_report_verdict(
    groups: &[Vec<BucketQuotaStatus>],
    checked_at: i64,
) -> QuotaReportVerdict {
    let mut saw_indeterminate = false;
    let mut exhausted_resets: Vec<Option<i64>> = Vec::new();

    for buckets in groups {
        if buckets.is_empty() {
            saw_indeterminate = true;
            continue;
        }
        if buckets
            .iter()
            .all(|status| matches!(status, BucketQuotaStatus::Disabled))
        {
            continue;
        }
        let mut has_exhausted = false;
        let mut has_remaining = false;
        let mut latest_future_reset: Option<i64> = None;
        for status in buckets {
            match *status {
                BucketQuotaStatus::Exhausted { next_reset_at } => {
                    has_exhausted = true;
                    if let Some(reset_at) = next_reset_at
                        && reset_at > checked_at
                    {
                        latest_future_reset =
                            Some(latest_future_reset.map_or(reset_at, |prev| prev.max(reset_at)));
                    }
                }
                BucketQuotaStatus::Remaining => has_remaining = true,
                BucketQuotaStatus::Unknown | BucketQuotaStatus::Disabled => {}
            }
        }
        if has_exhausted {
            exhausted_resets.push(latest_future_reset);
        } else if has_remaining {
            return QuotaReportVerdict::HasRemaining;
        } else {
            saw_indeterminate = true;
        }
    }

    if saw_indeterminate || exhausted_resets.is_empty() {
        return QuotaReportVerdict::Indeterminate;
    }
    let next_reset_at = exhausted_resets
        .into_iter()
        .try_fold(None::<i64>, |earliest, reset| {
            let reset = reset?;
            Some(Some(earliest.map_or(reset, |prev| prev.min(reset))))
        })
        .flatten();
    QuotaReportVerdict::AllExhausted { next_reset_at }
}

impl AcpAgentStrategy {
    pub(super) fn for_definition(definition: &AcpServiceDefinition) -> Self {
        match &definition.launch {
            AcpLaunch::Command { command, args }
                if agy_cli::is_launch(std::path::Path::new(command), args) =>
            {
                Self::AgyCli
            }
            AcpLaunch::Command { .. } => Self::Generic,
            AcpLaunch::Template(AcpProvider::Antigravity) => Self::Antigravity,
        }
    }

    pub(super) fn action(self, action: &AcpAuthAction) -> Option<pl_acp::auth::AuthAction> {
        match (self, self.operation_action(action)) {
            (_, AcpAuthAction::Check) => Some(pl_acp::auth::AuthAction::Check),
            (Self::Antigravity, AcpAuthAction::QueryUsage) => Some(
                pl_acp::auth::AuthAction::Probe(pl_acp::auth::ProbeRequest {
                    prompt: "/usage".into(),
                    budget: std::time::Duration::from_secs(60),
                    max_bytes: 256 * 1024,
                }),
            ),
            (Self::AgyCli, AcpAuthAction::QueryUsage) => Some(pl_acp::auth::AuthAction::Check),
            (Self::Generic, AcpAuthAction::QueryUsage) => None,
            (_, AcpAuthAction::Restart) => unreachable!("Restart is normalized above"),
        }
    }

    /// Preserve Restart in the owner identity, but execute exactly one ordinary strategy flow.
    pub(super) fn operation_action(self, action: &AcpAuthAction) -> AcpAuthAction {
        match action {
            AcpAuthAction::Restart if self.supports_usage() => AcpAuthAction::QueryUsage,
            AcpAuthAction::Restart => AcpAuthAction::Check,
            action => action.clone(),
        }
    }

    pub(super) fn supports_usage(self) -> bool {
        matches!(self, Self::Antigravity | Self::AgyCli)
    }

    pub(super) fn report(self, report: pl_acp::auth::ProbeReport) -> Option<ParsedUsageReport> {
        match self {
            Self::Antigravity => Some(antigravity::map_report(report)),
            Self::Generic | Self::AgyCli => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use BucketQuotaStatus::{Disabled, Exhausted, Remaining, Unknown};

    #[test]
    fn evaluates_partial_all_exhausted_disabled_empty_and_reset_bounds() {
        let now = 1_000;
        let cases = [
            (
                "no groups is indeterminate",
                vec![],
                QuotaReportVerdict::Indeterminate,
            ),
            (
                "all disabled groups are indeterminate",
                vec![vec![Disabled]],
                QuotaReportVerdict::Indeterminate,
            ),
            (
                "partial exhausted with remaining sibling does not block account",
                vec![
                    vec![Exhausted {
                        next_reset_at: Some(2_000),
                    }],
                    vec![Remaining],
                ],
                QuotaReportVerdict::HasRemaining,
            ),
            (
                "partial exhausted with unknown sibling stays indeterminate",
                vec![
                    vec![Exhausted {
                        next_reset_at: Some(2_000),
                    }],
                    vec![Unknown],
                ],
                QuotaReportVerdict::Indeterminate,
            ),
            (
                "partial exhausted with empty group stays indeterminate",
                vec![
                    vec![Exhausted {
                        next_reset_at: Some(2_000),
                    }],
                    vec![],
                ],
                QuotaReportVerdict::Indeterminate,
            ),
            (
                "exhausted plus all-disabled sibling blocks account",
                vec![
                    vec![Exhausted {
                        next_reset_at: Some(2_000),
                    }],
                    vec![Disabled],
                ],
                QuotaReportVerdict::AllExhausted {
                    next_reset_at: Some(2_000),
                },
            ),
            (
                "single group with exhausted weekly and positive five-hour blocks using exhausted reset",
                vec![vec![
                    Exhausted {
                        next_reset_at: Some(5_000),
                    },
                    Remaining,
                ]],
                QuotaReportVerdict::AllExhausted {
                    next_reset_at: Some(5_000),
                },
            ),
            (
                "within one group waits for latest exhausted reset",
                vec![vec![
                    Exhausted {
                        next_reset_at: Some(2_000),
                    },
                    Exhausted {
                        next_reset_at: Some(5_000),
                    },
                ]],
                QuotaReportVerdict::AllExhausted {
                    next_reset_at: Some(5_000),
                },
            ),
            (
                "across groups rechecks at earliest group recovery",
                vec![
                    vec![Exhausted {
                        next_reset_at: Some(2_000),
                    }],
                    vec![Exhausted {
                        next_reset_at: Some(5_000),
                    }],
                ],
                QuotaReportVerdict::AllExhausted {
                    next_reset_at: Some(2_000),
                },
            ),
            (
                "missing or past reset in any exhausted group yields none",
                vec![
                    vec![Exhausted {
                        next_reset_at: Some(2_000),
                    }],
                    vec![Exhausted {
                        next_reset_at: Some(now),
                    }],
                ],
                QuotaReportVerdict::AllExhausted {
                    next_reset_at: None,
                },
            ),
            (
                "single exhausted bucket without reset yields none",
                vec![vec![Exhausted {
                    next_reset_at: None,
                }]],
                QuotaReportVerdict::AllExhausted {
                    next_reset_at: None,
                },
            ),
        ];
        for (label, groups, expected) in cases {
            assert_eq!(evaluate_report_verdict(&groups, now), expected, "{label}");
        }
    }
}
