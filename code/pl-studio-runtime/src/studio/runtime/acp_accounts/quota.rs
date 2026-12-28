//! ACP 账号额度限制状态机、有界退避与自动复查调度。
//!
//! 持久化结构与私有连接身份摘要见 [`persistence`]。

mod persistence;
#[cfg(test)]
mod tests;

pub(super) use persistence::{STORAGE_KEY, connection_identity, encode_persisted, parse_persisted};

use std::time::Duration;

use tokio::time::Instant;

use crate::config::{AcpDefinitionEntry, AcpDefinitionsSnapshot};
use crate::{
    AccountQuotaRestriction, AccountQuotaRestrictionReason, AcpAuthAction, AcpAuthFailureCode,
    AcpAuthState, AcpConnectionState, StartAcpAuthRequest,
};

use super::registry::{Registry, Slot};
use super::strategy::{AcpAgentStrategy, QuotaReportVerdict};

pub(super) const MAX_CONCURRENT_QUOTA_RECHECKS: usize = 2;
pub(super) const QUOTA_BACKOFF_BASE_SECS: i64 = 60;
pub(super) const QUOTA_BACKOFF_MAX_SECS: i64 = 30 * 60;
pub(super) const QUOTA_PERSIST_RETRY_SECS: u64 = 30;
const QUOTA_SLEEP_SLICE_SECS: u64 = 3600;

/// 单个槽位的额度恢复调度状态；仅与当前连接身份绑定。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct QuotaRecoveryState {
    pub(super) observed_at: Option<i64>,
    /// 下一次允许自动复查的时间（Unix 秒 UTC）。
    pub(super) next_attempt_at: Option<i64>,
    pub(super) backoff_attempts: u32,
    /// 因版本不支持、认证方式不适用或缺少安装等非瞬态原因暂停自动复查。
    pub(super) paused: bool,
}

impl QuotaRecoveryState {
    pub(super) fn is_active(&self) -> bool {
        self.observed_at.is_some()
            || self.next_attempt_at.is_some()
            || self.backoff_attempts > 0
            || self.paused
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// 一次操作终态对额度限制与恢复调度的影响。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuotaOutcome {
    Report(QuotaReportVerdict),
    TransientFailure,
    /// 已到期的复查被取消：保留限制并推进退避，避免驱动立刻重发空转。
    CancelledDueAttempt,
    /// 版本/安装故障或当前认证方式不适用：保留限制并暂停自动复查，不视作永久无查询能力。
    PauseRecovery,
    /// 认证失效/中断/`Required`：保留限制并暂停自动复查，恢复认证后可复查。
    AuthInvalidated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct QuotaMutation {
    pub(super) persist_changed: bool,
}

/// 有上限的指数退避：60s、120s、240s、480s、960s、1800s（封顶）。
pub(super) fn quota_backoff_delay(attempt: u32) -> i64 {
    let shift = attempt.saturating_sub(1).min(5);
    QUOTA_BACKOFF_BASE_SECS
        .saturating_mul(1_i64 << shift)
        .min(QUOTA_BACKOFF_MAX_SECS)
}

fn advance_backoff(recovery: &mut QuotaRecoveryState, checked_at: i64) {
    recovery.backoff_attempts = recovery.backoff_attempts.saturating_add(1);
    recovery.next_attempt_at =
        Some(checked_at.saturating_add(quota_backoff_delay(recovery.backoff_attempts)));
}

/// 将对外公布的 `restriction.next_check_at` 与实际调度 `recovery.next_attempt_at` 保持一致。
///
/// 供应商原始重置时间仍保留在 `usage` 指标中。
pub(super) fn sync_next_check_at(
    restrictions: &mut [AccountQuotaRestriction],
    recovery: &QuotaRecoveryState,
) -> bool {
    let mut changed = false;
    for restriction in restrictions {
        if restriction.next_check_at != recovery.next_attempt_at {
            restriction.next_check_at = recovery.next_attempt_at;
            changed = true;
        }
    }
    changed
}

pub(super) fn record_backoff(
    restrictions: &mut [AccountQuotaRestriction],
    recovery: &mut QuotaRecoveryState,
    checked_at: i64,
) {
    advance_backoff(recovery, checked_at);
    sync_next_check_at(restrictions, recovery);
}

/// 非瞬态认证/安装/版本故障：保留事实并暂停自动复查，直到手动操作、安装更新、重新启用或身份变更。
pub(super) fn is_pause_failure(code: AcpAuthFailureCode) -> bool {
    matches!(
        code,
        AcpAuthFailureCode::PreparationRequired
            | AcpAuthFailureCode::InstallationInvalid
            | AcpAuthFailureCode::UnsupportedPlatform
            | AcpAuthFailureCode::ServerVersionMismatch
            | AcpAuthFailureCode::MissingExecutable
            | AcpAuthFailureCode::UnsupportedVersion
            | AcpAuthFailureCode::UnsupportedMethod
            | AcpAuthFailureCode::ConfigChanged
    )
}

/// 内存只读准入判断；`pending_verification == true` 不再拦截候选，`model_id == None` 为整户限制。
pub(super) fn is_blocked(restrictions: &[AccountQuotaRestriction], model_id: &str) -> bool {
    restrictions.iter().any(|restriction| {
        !restriction.pending_verification
            && restriction
                .model_id
                .as_deref()
                .is_none_or(|restricted| restricted == model_id)
    })
}

/// 应用一次操作裁决到指定槽位的限制与恢复状态。
pub(super) fn apply_quota_outcome(
    restrictions: &mut Vec<AccountQuotaRestriction>,
    recovery: &mut QuotaRecoveryState,
    outcome: QuotaOutcome,
    checked_at: i64,
) -> QuotaMutation {
    let before_restrictions = restrictions.clone();
    let before_recovery = recovery.clone();
    match outcome {
        QuotaOutcome::Report(QuotaReportVerdict::AllExhausted { next_reset_at }) => {
            recovery.observed_at = Some(checked_at);
            recovery.paused = false;
            if let Some(reset_at) = next_reset_at {
                recovery.backoff_attempts = 0;
                recovery.next_attempt_at = Some(reset_at);
            } else {
                advance_backoff(recovery, checked_at);
            }
            restrictions.clear();
            restrictions.push(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Exhausted,
                model_id: None,
                next_check_at: recovery.next_attempt_at,
                pending_verification: false,
            });
        }
        QuotaOutcome::Report(QuotaReportVerdict::HasRemaining) => {
            restrictions.clear();
            recovery.reset();
        }
        QuotaOutcome::Report(QuotaReportVerdict::Indeterminate) => {
            if !restrictions.is_empty() {
                recovery.paused = false;
                record_backoff(restrictions, recovery, checked_at);
            }
        }
        QuotaOutcome::TransientFailure | QuotaOutcome::CancelledDueAttempt => {
            if !restrictions.is_empty() {
                record_backoff(restrictions, recovery, checked_at);
            }
        }
        QuotaOutcome::PauseRecovery | QuotaOutcome::AuthInvalidated => {
            if !restrictions.is_empty() {
                recovery.paused = true;
                recovery.next_attempt_at = None;
                sync_next_check_at(restrictions, recovery);
            }
        }
    }
    let persist_changed = *restrictions != before_restrictions || *recovery != before_recovery;
    QuotaMutation { persist_changed }
}

/// 选出当前到期且满足并发上限的后台 `QueryUsage` 复查请求（按最久到期、账号 ID 稳定排序）。
pub(super) fn select_due_rechecks(
    registry: &Registry,
    snapshot: &AcpDefinitionsSnapshot,
    now: i64,
) -> Vec<StartAcpAuthRequest> {
    if registry.closed {
        return Vec::new();
    }
    let available = MAX_CONCURRENT_QUOTA_RECHECKS.saturating_sub(active_recheck_count(registry));
    if available == 0 {
        return Vec::new();
    }
    let mut due: Vec<(i64, &str, u64)> = snapshot
        .definitions
        .iter()
        .filter_map(|(id, entry)| {
            let slot = registry.slots.get(id)?;
            if !recheck_eligible(registry, slot, entry) {
                return None;
            }
            let due_at = slot.quota_recovery.next_attempt_at.unwrap_or(0);
            (due_at <= now).then_some((due_at, id.as_str(), entry.connection_revision))
        })
        .collect();
    due.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(right.1)));
    due.into_iter()
        .take(available)
        .map(|(_, account_id, revision)| StartAcpAuthRequest {
            operation_id: format!("quota-recheck-{}", uuid::Uuid::new_v4()),
            account_id: account_id.to_owned(),
            expected_connection_revision: revision,
            action: AcpAuthAction::QueryUsage,
        })
        .collect()
}

/// 计算下一次额度复查的睡眠截止时间；并发已满时返回 `None`，等待进行中复查收束唤醒。
pub(super) fn next_recheck_deadline(
    registry: &Registry,
    snapshot: &AcpDefinitionsSnapshot,
    now_unix: i64,
    now_instant: Instant,
) -> Option<Instant> {
    if registry.closed || active_recheck_count(registry) >= MAX_CONCURRENT_QUOTA_RECHECKS {
        return None;
    }
    let earliest = snapshot
        .definitions
        .iter()
        .filter_map(|(id, entry)| {
            let slot = registry.slots.get(id)?;
            if !recheck_eligible(registry, slot, entry) {
                return None;
            }
            Some(slot.quota_recovery.next_attempt_at.unwrap_or(now_unix))
        })
        .min()?;
    let wait_secs = if earliest <= now_unix {
        QUOTA_BACKOFF_BASE_SECS as u64
    } else {
        (earliest.saturating_sub(now_unix) as u64).min(QUOTA_SLEEP_SLICE_SECS)
    };
    Some(now_instant + Duration::from_secs(wait_secs.max(1)))
}

fn active_recheck_count(registry: &Registry) -> usize {
    registry
        .slots
        .values()
        .filter(|slot| {
            slot.operation
                .as_ref()
                .is_some_and(|operation| operation.is_quota_recheck)
        })
        .count()
}

fn recheck_eligible(registry: &Registry, slot: &Slot, entry: &AcpDefinitionEntry) -> bool {
    !registry.closed
        && !slot.retired
        && entry.definition.enabled
        && slot.identity.enabled
        && slot.revision == entry.connection_revision
        && AcpAgentStrategy::for_definition(&entry.definition).supports_usage()
        && !slot.quota_restrictions.is_empty()
        && !slot.quota_recovery.paused
        && slot.operation.is_none()
        && !matches!(
            slot.state,
            AcpAuthState::Required { .. } | AcpAuthState::Authenticating { .. }
        )
        && !matches!(
            &slot.state,
            AcpAuthState::Failed { failure }
                if failure.code == AcpAuthFailureCode::Authentication
                    || is_pause_failure(failure.code)
        )
        && !matches!(
            slot.lifecycle.state,
            AcpConnectionState::Blocked { .. } | AcpConnectionState::Stopping
        )
        && !(matches!(slot.lifecycle.state, AcpConnectionState::Retrying { .. })
            && slot.connection_requested)
}
