//! ACP 认证 owner 的唯一可变事实与状态机。
//!
//! 这里持有：独立 `acpAuth` revision、已观察的 Settings revision 水位、关闭闸门、每条接入的
//! 连接身份与操作槽位、本 runtime 生命周期内的已受理操作身份。接入记录的**创建与退役只发生在
//! [`AcpAccountInner::observe_committed`]**；其它路径（读取、投影、命令准入）都只消费这些事实。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{
    AcpAuthAccount, AcpAuthActiveOperation, AcpAuthFailure, AcpAuthSnapshot, AcpAuthState,
    AcpUsageObservation,
};
use tokio_util::sync::CancellationToken;

use crate::config::{AcpDefinitionEntry, AcpDefinitionsSnapshot, ConfigRuntime};
use crate::studio::{paths::StudioPaths, unix_seconds};

use pl_remote_helper::Executor;

use pl_acp_install::acp_ops::{AcpTaskSlot, CommandLedger};

use super::super::state_cell::StateCell;

/// 一次操作收束后的业务终态与可选附带观察。
pub(super) struct OperationOutcome {
    pub(super) terminal: AcpAuthState,
    pub(super) usage_update: Option<AcpUsageObservation>,
    pub(super) configuration: Option<super::config_cache::ConfigurationObservation>,
    pub(super) quota_outcome: Option<super::quota::QuotaOutcome>,
}

impl OperationOutcome {
    pub(super) fn terminal(terminal: AcpAuthState) -> Self {
        Self {
            terminal,
            usage_update: None,
            configuration: None,
            quota_outcome: None,
        }
    }
}

/// 每条接入在认证 owner 中的代次记录。
pub(super) struct Slot {
    pub(super) identity: ConnectionIdentity,
    /// 该连接身份的非密钥 revision；名称编辑不改变它。
    pub(super) revision: u64,
    pub(super) state: AcpAuthState,
    /// 当前连接代次最近一次额度观察；只存在内存中。
    pub(super) usage: Option<AcpUsageObservation>,
    /// 当前 `usage` 为 `Failed`/`Unavailable` 时保留的前一次 `Ready` 观察；只存在内存中。
    pub(super) last_successful_usage: Option<AcpUsageObservation>,
    /// 当前连接定义对应的私有额度身份摘要。
    pub(super) quota_identity: String,
    /// 当前生效的额度限制（随 `acpAuth` 快照发布并经 `SettingsStore` 持久化）。
    pub(super) quota_restrictions: Vec<crate::AccountQuotaRestriction>,
    /// 自动复查调度状态（重置时间或退避截止、暂停标记）。
    pub(super) quota_recovery: super::quota::QuotaRecoveryState,
    pub(super) initial_configuration: Option<super::config_cache::ConfigurationObservation>,
    pub(super) config_cache_loaded: bool,
    pub(super) configuration_stale: bool,
    /// A formal session contradicted the observation while this probe was
    /// already in flight. Its result may settle authentication but not cache.
    pub(super) discard_configuration_from: Option<u64>,
    pub(super) configuration_retry_at: i64,
    pub(super) connection_requested: bool,
    /// 已从配置删除但仍持有资源责任的退役记录；不进入已发布快照。
    pub(super) retired: bool,
    pub(super) operation: Option<Arc<Operation>>,
    pub(super) connection: Option<Arc<super::connection::AccountConnection>>,
    pub(super) background_scheduled: bool,
    pub(super) lifecycle: super::lifecycle::ConnectionLifecycle,
}

impl Slot {
    /// 从操作槽位里真正 operation 的冻结身份投影进行中操作。
    ///
    /// 与 state 在同一把 registry 锁内读取：连接已替换但旧操作仍在收束时，保留旧操作
    /// 的真实修订与动作，不按当前 state、时间或 usage 推测（design/28 §28.9）。
    fn active_operation(&self) -> Option<AcpAuthActiveOperation> {
        self.operation
            .as_ref()
            .map(|operation| operation.active_operation_view())
    }

    /// 在 slot 内裁决匹配操作并释放占用；返回该记录是否已退役。
    fn finish_operation(
        &mut self,
        generation: u64,
        connection_revision: u64,
        terminal: AcpAuthState,
        usage_update: Option<AcpUsageObservation>,
        quota_outcome: Option<super::quota::QuotaOutcome>,
    ) -> Option<(bool, bool)> {
        let operation = self.operation.as_ref()?;
        if operation.generation != generation {
            return None;
        }
        let auth_aborted = operation.auth_required_aborted.load(Ordering::Acquire);
        let cancelling = !auth_aborted
            && (operation.cancel_requested.load(Ordering::Acquire)
                || operation.cancel.is_cancelled()
                || matches!(
                    &self.state,
                    AcpAuthState::Cancelling { operation_id }
                        if operation_id == &operation.operation_id
                ));
        let cleanup_failed = matches!(&terminal, AcpAuthState::Failed { failure }
            if matches!(failure.stage, crate::AcpAuthStage::Close | crate::AcpAuthStage::Cleanup));
        let decided = if cancelling && !cleanup_failed {
            AcpAuthState::Cancelled
        } else {
            terminal
        };
        let same_connection = self.revision == connection_revision;
        let preserve_verified = same_connection
            && matches!(operation.action, crate::AcpAuthAction::QueryUsage)
            && matches!(self.state, AcpAuthState::Verified { .. })
            && matches!(self.lifecycle.state, crate::AcpConnectionState::Ready);
        let checking_config = matches!(operation.action, crate::AcpAuthAction::Check);
        let was_quota_recheck = operation.is_quota_recheck;
        self.operation = None;
        let outcome_checked_at = usage_update
            .as_ref()
            .map_or_else(unix_seconds, |usage| usage.checked_at);
        let mut persist_changed = false;
        if !self.retired {
            if !same_connection {
                self.state = AcpAuthState::Unchecked;
            } else {
                let is_due_now = !self.quota_recovery.paused
                    && self
                        .quota_recovery
                        .next_attempt_at
                        .is_none_or(|due| due <= outcome_checked_at);
                let outcome = classify_quota_outcome(
                    &decided,
                    quota_outcome,
                    auth_aborted,
                    cancelling && !cleanup_failed,
                    was_quota_recheck,
                    is_due_now && !self.quota_restrictions.is_empty(),
                );
                if preserve_verified {
                    if !(cancelling && !cleanup_failed) {
                        self.apply_preserving_terminal(decided, usage_update);
                    }
                } else {
                    self.state = decided;
                    if !cancelling && let Some(usage) = usage_update {
                        self.update_usage(usage);
                    }
                }
                if let Some(outcome) = outcome {
                    persist_changed |= self.apply_quota_outcome(outcome, outcome_checked_at);
                } else if !preserve_verified
                    && !cancelling
                    && !was_quota_recheck
                    && checking_config
                    && matches!(self.state, AcpAuthState::Verified { .. })
                    && self.quota_recovery.paused
                    && !self.quota_restrictions.is_empty()
                {
                    self.quota_recovery.paused = false;
                    self.quota_recovery.next_attempt_at = Some(unix_seconds());
                    super::quota::sync_next_check_at(
                        &mut self.quota_restrictions,
                        &self.quota_recovery,
                    );
                    persist_changed = true;
                }
            }
        }
        Some((self.retired, persist_changed))
    }

    fn apply_preserving_terminal(
        &mut self,
        decided: AcpAuthState,
        usage_update: Option<AcpUsageObservation>,
    ) {
        match &decided {
            AcpAuthState::Verified { .. } => {
                self.state = decided;
                if let Some(usage) = usage_update {
                    self.update_usage(usage);
                }
            }
            AcpAuthState::Failed { failure } => {
                if invalidates_verified_auth(failure) {
                    self.state = decided;
                } else {
                    let next = usage_update.unwrap_or_else(|| AcpUsageObservation {
                        checked_at: unix_seconds(),
                        state: crate::AcpUsageState::Failed {
                            code: map_usage_failure_code(failure.code),
                        },
                    });
                    self.update_usage(next);
                }
            }
            AcpAuthState::Cancelled => {
                // Keep Verified on Ready connection.
            }
            _ => {
                self.state = decided;
            }
        }
    }

    fn update_usage(&mut self, next: AcpUsageObservation) {
        match &next.state {
            crate::AcpUsageState::Ready { .. } | crate::AcpUsageState::NotApplicable => {
                self.last_successful_usage = None;
            }
            crate::AcpUsageState::Failed { .. } | crate::AcpUsageState::Unavailable => {
                if let Some(current) = self.usage.as_ref()
                    && matches!(current.state, crate::AcpUsageState::Ready { .. })
                {
                    self.last_successful_usage = Some(current.clone());
                }
            }
        }
        self.usage = Some(next);
    }

    fn apply_quota_outcome(
        &mut self,
        outcome: super::quota::QuotaOutcome,
        checked_at: i64,
    ) -> bool {
        super::quota::apply_quota_outcome(
            &mut self.quota_restrictions,
            &mut self.quota_recovery,
            outcome,
            checked_at,
        )
        .persist_changed
    }
}

fn invalidates_verified_auth(failure: &AcpAuthFailure) -> bool {
    matches!(
        failure.stage,
        crate::AcpAuthStage::Close
            | crate::AcpAuthStage::Cleanup
            | crate::AcpAuthStage::Prepare
            | crate::AcpAuthStage::Process
            | crate::AcpAuthStage::Initialize
            | crate::AcpAuthStage::Authenticate
    ) || matches!(
        failure.code,
        crate::AcpAuthFailureCode::Transport
            | crate::AcpAuthFailureCode::Authentication
            | crate::AcpAuthFailureCode::UnsupportedVersion
            | crate::AcpAuthFailureCode::ServerVersionMismatch
            | crate::AcpAuthFailureCode::PreparationRequired
            | crate::AcpAuthFailureCode::InstallationInvalid
            | crate::AcpAuthFailureCode::MissingExecutable
            | crate::AcpAuthFailureCode::UnsupportedPlatform
            | crate::AcpAuthFailureCode::ConfigChanged
            | crate::AcpAuthFailureCode::Cleanup
    )
}

fn classify_quota_outcome(
    decided: &AcpAuthState,
    quota_outcome: Option<super::quota::QuotaOutcome>,
    auth_aborted: bool,
    cancelled_cleanly: bool,
    was_quota_recheck: bool,
    due_restricted: bool,
) -> Option<super::quota::QuotaOutcome> {
    if auth_aborted {
        return Some(super::quota::QuotaOutcome::AuthInvalidated);
    }
    if cancelled_cleanly {
        return (was_quota_recheck || due_restricted)
            .then_some(super::quota::QuotaOutcome::CancelledDueAttempt);
    }
    match decided {
        AcpAuthState::Verified { .. } => quota_outcome,
        AcpAuthState::Required { .. } | AcpAuthState::Authenticating { .. } => {
            Some(super::quota::QuotaOutcome::AuthInvalidated)
        }
        AcpAuthState::Failed { failure }
            if failure.code == crate::AcpAuthFailureCode::Authentication =>
        {
            Some(super::quota::QuotaOutcome::AuthInvalidated)
        }
        AcpAuthState::Failed { failure } if super::quota::is_pause_failure(failure.code) => {
            Some(super::quota::QuotaOutcome::PauseRecovery)
        }
        AcpAuthState::Failed { .. } => Some(super::quota::QuotaOutcome::TransientFailure),
        _ => None,
    }
}

fn map_usage_failure_code(code: crate::AcpAuthFailureCode) -> crate::AcpUsageFailureCode {
    match code {
        crate::AcpAuthFailureCode::Timeout => crate::AcpUsageFailureCode::Timeout,
        crate::AcpAuthFailureCode::ResourceLimit => crate::AcpUsageFailureCode::ResourceLimit,
        crate::AcpAuthFailureCode::Transport => crate::AcpUsageFailureCode::Transport,
        _ => crate::AcpUsageFailureCode::Query,
    }
}

/// ConfigRuntime owns connection revisions; auth only tracks its admitted identity, enabled state, and configured template kind.
/// Does NOT encode mutable on-disk server patch version so upgrades never trigger `StaleRevision` on Settings views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ConnectionIdentity {
    revision: u64,
    pub(super) enabled: bool,
    template: Option<crate::config::AcpProvider>,
}
impl ConnectionIdentity {
    pub(super) fn of(entry: &AcpDefinitionEntry) -> Self {
        Self {
            revision: entry.connection_revision,
            enabled: entry.definition.enabled,
            template: entry.definition.template_kind(),
        }
    }
}

/// 一次进行中的认证操作；owner 只通过它取消与等待，不在此持有进程。
pub(super) struct Operation {
    pub(super) operation_id: String,
    pub(super) account_id: String,
    pub(super) connection_revision: u64,
    pub(super) generation: u64,
    /// 受理时冻结的启动意图；快照投影与收尾裁决都消费它，不重新读取 state。
    pub(super) action: crate::AcpAuthAction,
    pub(super) is_quota_recheck: bool,
    pub(super) cancel_on_auth_required: bool,
    pub(super) auth_required_aborted: AtomicBool,
    pub(super) cancel: CancellationToken,
    pub(super) cancel_requested: AtomicBool,
    pub(super) authentication: tokio::sync::mpsc::Sender<pl_acp::auth::AuthCommand>,
    /// supervisor 的真实 join 出口。借用等待，关闭 future 被取消也不会取走句柄。
    pub(super) join: AcpTaskSlot,
}

impl Operation {
    /// 该操作冻结身份的活动操作投影；快照投影与 `Busy` 拒绝切面共用同一来源。
    pub(super) fn active_operation_view(&self) -> AcpAuthActiveOperation {
        AcpAuthActiveOperation {
            operation_id: self.operation_id.clone(),
            connection_revision: self.connection_revision,
            action: self.action.clone(),
        }
    }
}

impl std::fmt::Debug for Operation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AcpAuthOperation")
            .field("account_id", &self.account_id)
            .field("generation", &self.generation)
            .field("connection_revision", &self.connection_revision)
            .finish_non_exhaustive()
    }
}

/// 一个已受理 operation ID 绑定的完整意图；同 ID 只允许同一意图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AcceptedIntent {
    pub(super) account_id: String,
    pub(super) connection_revision: u64,
    pub(super) action: AcceptedAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AcceptedAction {
    Start(crate::AcpAuthAction),
    Continue {
        target_operation_id: String,
        method_id: String,
    },
}

/// owner 的可变事实：独立 revision、Settings 水位、关闭闸门、连接身份、操作槽位与已受理身份。
#[derive(Default)]
pub(super) struct Registry {
    pub(super) revision: u64,
    pub(super) updated_at: i64,
    pub(super) next_generation: u64,
    /// 已观察过的 Settings revision；只接受不旧于它的快照，绝不回退。
    pub(super) settings_revision: u64,
    /// 关闭闸门：与 start 登记同锁，一旦封闭不再接受新操作。
    pub(super) closed: bool,
    pub(super) quota_load_ok: bool,
    pub(super) quota_persist_seq: u64,
    pub(super) quota_flushed_seq: u64,
    pub(super) quota_final_flush_attempted_seq: u64,
    pub(super) quota_flush_retry_at: Option<tokio::time::Instant>,
    pub(super) slots: BTreeMap<String, Slot>,
    pub(super) retiring: Vec<Arc<super::connection::AccountConnection>>,
    /// 退役或关闭期间的有界诊断，即使原连接已撤下也保留失败。
    pub(super) retirement_issue: Option<String>,
    /// 已受理操作身份（含已完成）；容量有界、只增不减，重启运行时才重置。
    pub(super) accepted: CommandLedger<AcceptedIntent>,
}

impl Registry {
    pub(super) fn bump(&mut self) {
        self.revision = self.revision.saturating_add(1);
        self.updated_at = unix_seconds();
    }

    pub(super) fn mint_generation(&mut self) -> u64 {
        self.next_generation = self.next_generation.saturating_add(1);
        self.next_generation
    }

    /// 已发布快照：只含当前仍存在于配置中的接入。
    pub(super) fn snapshot(&self) -> AcpAuthSnapshot {
        AcpAuthSnapshot {
            revision: self.revision,
            updated_at: self.updated_at,
            accounts: self
                .slots
                .iter()
                .filter(|(_, slot)| !slot.retired)
                .map(|(account_id, slot)| AcpAuthAccount {
                    account_id: account_id.clone(),
                    connection_revision: slot.revision,
                    connection: slot.lifecycle.state.clone(),
                    state: slot.state.clone(),
                    usage: slot.usage.clone(),
                    last_successful_usage: slot
                        .usage
                        .as_ref()
                        .is_some_and(|usage| {
                            matches!(
                                usage.state,
                                crate::AcpUsageState::Failed { .. }
                                    | crate::AcpUsageState::Unavailable
                            )
                        })
                        .then(|| slot.last_successful_usage.clone())
                        .flatten(),
                    active_operation: slot.active_operation(),
                    quota_restrictions: slot.quota_restrictions.clone(),
                })
                .collect(),
        }
    }
}

pub(super) struct AcpAccountInner {
    pub(super) paths: StudioPaths,
    pub(super) settings: pl_studio_storage::settings::SettingsStore,
    pub(super) config: ConfigRuntime,
    pub(super) workers: Executor,
    pub(super) mcp_source: crate::host_mcp_assets::HostMcpSource,
    pub(super) retirement_wake: Arc<tokio::sync::Notify>,
    pub(super) retirement_join: AcpTaskSlot,
    registry: StateCell<Registry>,
    /// Monotonic registry revision used as the observation wake sequence.
    pub(super) updates: tokio::sync::watch::Sender<u64>,
}

impl AcpAccountInner {
    pub(super) fn new(
        paths: StudioPaths,
        settings: pl_studio_storage::settings::SettingsStore,
        config: ConfigRuntime,
        workers: Executor,
        mcp_source: crate::host_mcp_assets::HostMcpSource,
    ) -> Self {
        Self {
            paths,
            settings,
            config,
            workers,
            mcp_source,
            retirement_wake: Arc::new(tokio::sync::Notify::new()),
            retirement_join: AcpTaskSlot::default(),
            registry: StateCell::new(Registry::default()),
            updates: tokio::sync::watch::Sender::new(0),
        }
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock()
    }

    pub(super) fn notify(&self) {
        self.updates.send_modify(|revision| *revision += 1);
    }

    /// 与已提交的 canonical Settings 对齐连接身份：新接入登记、身份变化撤旧代次、删除标记退役。
    ///
    /// 由 [`crate::config::SettingsCommitObserver`] 在 Settings command 锁内调用，因此这里看到的
    /// revision 与 canonical 配置是一对不可分割的事实；只接受不旧于已观察水位的快照，迟到的旧
    /// 快照直接忽略，绝不回退 registry 或误取消当前有效操作。
    ///
    /// 只发取消信号，不 join 也不清理进程——真正的收束由操作 supervisor 完成。
    pub(super) fn observe_committed(
        &self,
        settings_revision: u64,
        config: &AcpDefinitionsSnapshot,
    ) {
        let mut registry = self.lock();
        if settings_revision < registry.settings_revision {
            tracing::debug!(
                observed = registry.settings_revision,
                incoming = settings_revision,
                "ignoring stale ACP settings observation"
            );
            return;
        }
        registry.settings_revision = settings_revision;
        let mut changed = false;
        let mut quota_dirty = false;
        let mut cancelled = 0usize;
        let mut retiring = Vec::new();
        for (account_id, account) in &config.definitions {
            let identity = ConnectionIdentity::of(account);
            let quota_identity = super::quota::connection_identity(&account.definition);
            if !registry.slots.contains_key(account_id) {
                let revision = account.connection_revision;
                registry.slots.insert(
                    account_id.clone(),
                    Slot {
                        identity,
                        revision,
                        state: AcpAuthState::Unchecked,
                        usage: None,
                        last_successful_usage: None,
                        quota_identity,
                        quota_restrictions: Vec::new(),
                        quota_recovery: Default::default(),
                        initial_configuration: None,
                        config_cache_loaded: false,
                        configuration_stale: false,
                        discard_configuration_from: None,
                        configuration_retry_at: 0,
                        connection_requested: false,
                        retired: false,
                        operation: None,
                        connection: None,
                        background_scheduled: false,
                        lifecycle: Default::default(),
                    },
                );
                changed = true;
                continue;
            }
            let stale = registry.slots.get(account_id).is_some_and(|slot| {
                slot.retired || slot.identity != identity || slot.quota_identity != quota_identity
            });
            if !stale {
                continue;
            }
            // 定义连接身份或启用资格变化：旧认证操作立即撤销，但保留真实收束责任。
            let revision = account.connection_revision;
            let Some(slot) = registry.slots.get_mut(account_id) else {
                continue;
            };
            let connection_changed =
                slot.retired || slot.revision != revision || slot.quota_identity != quota_identity;
            let pending = slot
                .operation
                .as_ref()
                .map(|operation| operation.operation_id.clone());
            slot.identity = identity;
            if connection_changed {
                if !slot.quota_restrictions.is_empty() || slot.quota_recovery.is_active() {
                    quota_dirty = true;
                }
                slot.quota_identity = quota_identity;
                slot.quota_restrictions.clear();
                slot.quota_recovery.reset();
            } else if slot.identity.enabled
                && slot.quota_recovery.paused
                && !slot.quota_restrictions.is_empty()
            {
                slot.quota_recovery.paused = false;
                if slot.quota_recovery.next_attempt_at.is_none() {
                    slot.quota_recovery.next_attempt_at = Some(unix_seconds());
                }
                super::quota::sync_next_check_at(
                    &mut slot.quota_restrictions,
                    &slot.quota_recovery,
                );
                quota_dirty = true;
            }
            slot.background_scheduled = false;
            slot.lifecycle.reset();
            if let Some(connection) = slot.connection.take() {
                connection.signal_cancel();
                slot.lifecycle.state = crate::AcpConnectionState::Stopping;
                retiring.push(connection);
            }
            slot.retired = false;
            slot.revision = revision;
            slot.usage = None;
            slot.last_successful_usage = None;
            slot.initial_configuration = None;
            slot.config_cache_loaded = false;
            slot.configuration_stale = false;
            slot.discard_configuration_from = None;
            slot.configuration_retry_at = 0;
            // 旧 owner 仍被占用时，新代次显示为 busy 非终态，不能谎称空闲。
            slot.state = match pending.as_ref() {
                Some(operation_id) => AcpAuthState::Closing {
                    operation_id: operation_id.clone(),
                    failure: None,
                },
                None => AcpAuthState::Unchecked,
            };
            if pending.is_some() {
                if let Some(operation) = slot.operation.as_ref() {
                    operation.cancel.cancel();
                }
                cancelled += 1;
            }
            changed = true;
        }
        let known: std::collections::BTreeSet<&String> = config.definitions.keys().collect();
        let removed: Vec<String> = registry
            .slots
            .keys()
            .filter(|account_id| !known.contains(account_id))
            .cloned()
            .collect();
        for account_id in removed {
            let Some(slot) = registry.slots.get_mut(&account_id) else {
                continue;
            };
            if slot.retired {
                continue;
            }
            slot.retired = true;
            slot.usage = None;
            slot.last_successful_usage = None;
            if !slot.quota_restrictions.is_empty() || slot.quota_recovery.is_active() {
                slot.quota_restrictions.clear();
                slot.quota_recovery.reset();
                quota_dirty = true;
            }
            if let Some(connection) = slot.connection.take() {
                connection.signal_cancel();
                slot.lifecycle.state = crate::AcpConnectionState::Stopping;
                retiring.push(connection);
            }
            if let Some(operation) = slot.operation.as_ref() {
                operation.cancel.cancel();
                cancelled += 1;
            }
            changed = true;
        }
        // 已退役且没有在途操作的记录不再持有任何资源责任。
        registry.retiring.extend(retiring);
        if quota_dirty {
            registry.quota_persist_seq = registry.quota_persist_seq.saturating_add(1);
        }
        self.retirement_wake.notify_one();
        registry
            .slots
            .retain(|_, slot| !(slot.retired && slot.operation.is_none()));
        if cancelled > 0 {
            tracing::info!(
                accounts = cancelled,
                "cancelled ACP auth operations after connection identity change"
            );
        }
        if !changed {
            return;
        }
        registry.bump();
        self.notify();
        drop(registry);
    }

    /// 在当前操作代次内应用一次状态转换；任何身份/代次不匹配都是迟到或过期结果，直接丢弃。
    fn transition_state(
        &self,
        account_id: &str,
        generation: u64,
        connection_revision: u64,
        apply: impl FnOnce(&AcpAuthState) -> Option<AcpAuthState>,
    ) {
        let mut registry = self.lock();
        let Some(slot) = registry.slots.get_mut(account_id) else {
            return;
        };
        if slot.retired || slot.revision != connection_revision {
            tracing::debug!(
                account = %account_id,
                "dropping ACP auth result for a stale connection identity"
            );
            return;
        }
        let current = slot
            .operation
            .as_ref()
            .is_some_and(|operation| operation.generation == generation);
        if !current {
            tracing::debug!(
                account = %account_id,
                "dropping ACP auth result for a superseded operation"
            );
            return;
        }
        let Some(next) = apply(&slot.state) else {
            return;
        };
        if slot.state == next {
            return;
        }
        if matches!(
            next,
            AcpAuthState::Required { .. } | AcpAuthState::Authenticating { .. }
        ) {
            slot.initial_configuration = None;
            slot.config_cache_loaded = true;
        }
        slot.state = next;
        registry.bump();
        self.notify();
        drop(registry);
    }

    /// 发布协议进度：只允许从活跃阶段推进，取消中/收束中/终态一律不被覆盖；
    /// 已在就绪连接保持 `Verified` 的额度查询只允许因 `Required` 离开 `Verified`。
    pub(super) fn publish_progress(
        &self,
        account_id: &str,
        generation: u64,
        connection_revision: u64,
        state: AcpAuthState,
    ) {
        self.transition_state(
            account_id,
            generation,
            connection_revision,
            |current| match current {
                AcpAuthState::Checking { .. }
                | AcpAuthState::Required { .. }
                | AcpAuthState::Authenticating { .. }
                | AcpAuthState::Verifying { .. } => Some(state),
                AcpAuthState::Verified { .. } if matches!(state, AcpAuthState::Required { .. }) => {
                    Some(state)
                }
                _ => None,
            },
        );
    }

    /// 进入/更新收束中：busy 非终态，且绝不覆盖已取消代次或保持中的 `Verified`。
    pub(super) fn publish_closing(
        &self,
        account_id: &str,
        generation: u64,
        connection_revision: u64,
        failure: Option<AcpAuthFailure>,
    ) {
        self.transition_state(
            account_id,
            generation,
            connection_revision,
            |current| match current {
                AcpAuthState::Checking { operation_id }
                | AcpAuthState::Required { operation_id, .. }
                | AcpAuthState::Authenticating { operation_id, .. }
                | AcpAuthState::Verifying { operation_id }
                | AcpAuthState::Closing { operation_id, .. } => Some(AcpAuthState::Closing {
                    operation_id: operation_id.clone(),
                    failure,
                }),
                AcpAuthState::Verified { .. } => None,
                _ => None,
            },
        );
    }

    /// 提交一次操作的终态并**在同一把锁里**释放匹配的 operation 占用，随后只发一次事件。
    ///
    /// 已受理的取消在同一把锁内最终裁决：业务终态一律收敛为 `Cancelled`（取消胜过迟到成功
    /// 和协议失败），而真实清理失败保留 `Failed` 不被掩盖；退役接入直接移除记录且不
    /// 回显；连接身份在收束期间已变化时，旧结果不回写新代次，而是把新代次重置为 `Unchecked`。
    pub(super) fn complete_operation(
        &self,
        account_id: &str,
        generation: u64,
        connection_revision: u64,
        outcome: OperationOutcome,
    ) {
        let OperationOutcome {
            terminal,
            usage_update,
            configuration,
            quota_outcome,
        } = outcome;
        let mut registry = self.lock();
        let Some(slot) = registry.slots.get_mut(account_id) else {
            return;
        };
        let checking_config = slot
            .operation
            .as_ref()
            .is_some_and(|operation| matches!(operation.action, crate::AcpAuthAction::Check));
        let Some((retired, persist_changed)) = slot.finish_operation(
            generation,
            connection_revision,
            terminal,
            usage_update,
            quota_outcome,
        ) else {
            return;
        };
        // 退役记录不再回显，资源确认停止后直接移除。
        if retired {
            registry.slots.remove(account_id);
        } else if slot.revision == connection_revision {
            if checking_config && matches!(slot.state, AcpAuthState::Failed { .. }) {
                slot.configuration_retry_at =
                    unix_seconds() + super::config_cache::FAILURE_BACKOFF_SECONDS;
            }
            match &slot.state {
                AcpAuthState::Verified { .. } => {
                    if let Some(configuration) = configuration
                        && slot.discard_configuration_from != Some(generation)
                    {
                        slot.initial_configuration = Some(configuration);
                        slot.config_cache_loaded = true;
                        slot.configuration_stale = false;
                        slot.configuration_retry_at = 0;
                    }
                }
                AcpAuthState::Failed { failure }
                    if failure.code == crate::AcpAuthFailureCode::Authentication =>
                {
                    slot.initial_configuration = None;
                    slot.config_cache_loaded = true;
                }
                _ => {}
            }
            if slot.discard_configuration_from == Some(generation) {
                slot.discard_configuration_from = None;
            }
        }
        if persist_changed {
            registry.quota_persist_seq = registry.quota_persist_seq.saturating_add(1);
        }
        registry.bump();
        self.notify();
        drop(registry);
        // The lifecycle driver alone schedules follow-up work after this operation.
        self.retirement_wake.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AcpUsageFailureCode, AcpUsageState};

    fn exhausted_restriction(next_check_at: Option<i64>) -> crate::AccountQuotaRestriction {
        crate::AccountQuotaRestriction {
            reason: crate::AccountQuotaRestrictionReason::Exhausted,
            model_id: None,
            next_check_at,
            pending_verification: false,
        }
    }

    fn operation(generation: u64, revision: u64, action: crate::AcpAuthAction) -> Arc<Operation> {
        Arc::new(Operation {
            operation_id: "op".into(),
            account_id: "account".into(),
            connection_revision: revision,
            generation,
            action,
            is_quota_recheck: false,
            cancel_on_auth_required: false,
            auth_required_aborted: AtomicBool::new(false),
            cancel: CancellationToken::new(),
            cancel_requested: AtomicBool::new(false),
            authentication: tokio::sync::mpsc::channel(1).0,
            join: AcpTaskSlot::default(),
        })
    }

    fn observation(checked_at: i64, state: AcpUsageState) -> AcpUsageObservation {
        AcpUsageObservation { checked_at, state }
    }

    fn slot(state: AcpAuthState, usage: Option<AcpUsageObservation>) -> Slot {
        Slot {
            identity: ConnectionIdentity {
                revision: 7,
                enabled: true,
                template: None,
            },
            revision: 7,
            state,
            usage,
            last_successful_usage: None,
            quota_identity: "identity-7".into(),
            quota_restrictions: Vec::new(),
            quota_recovery: Default::default(),
            initial_configuration: None,
            config_cache_loaded: false,
            configuration_stale: false,
            discard_configuration_from: None,
            configuration_retry_at: 0,
            connection_requested: false,
            retired: false,
            connection: None,
            background_scheduled: false,
            lifecycle: Default::default(),
            operation: Some(operation(3, 7, crate::AcpAuthAction::QueryUsage)),
        }
    }

    #[test]
    fn snapshot_projects_the_real_operation_identity_for_both_actions() {
        for action in [
            crate::AcpAuthAction::Check,
            crate::AcpAuthAction::QueryUsage,
        ] {
            let mut registry = Registry::default();
            registry.slots.insert(
                "account".into(),
                Slot {
                    identity: ConnectionIdentity {
                        revision: 7,
                        enabled: true,
                        template: None,
                    },
                    revision: 7,
                    state: AcpAuthState::Checking {
                        operation_id: "op".into(),
                    },
                    usage: None,
                    last_successful_usage: None,
                    quota_identity: "identity-7".into(),
                    quota_restrictions: Vec::new(),
                    quota_recovery: Default::default(),
                    initial_configuration: None,
                    config_cache_loaded: false,
                    configuration_stale: false,
                    discard_configuration_from: None,
                    configuration_retry_at: 0,
                    connection_requested: false,
                    retired: false,
                    connection: None,
                    background_scheduled: false,
                    lifecycle: Default::default(),
                    operation: Some(operation(3, 7, action.clone())),
                },
            );
            let snapshot = registry.snapshot();
            let account = &snapshot.accounts[0];
            // 忙碌状态的 operationId 与活动操作身份一致；类型来自准入冻结的意图。
            assert_eq!(account.state.operation_id(), Some("op"));
            assert_eq!(
                account.active_operation,
                Some(AcpAuthActiveOperation {
                    operation_id: "op".into(),
                    connection_revision: 7,
                    action: action.clone(),
                })
            );
        }
    }

    #[test]
    fn replaced_connection_keeps_the_old_operation_revision_and_action() {
        let mut registry = Registry::default();
        registry.slots.insert(
            "account".into(),
            Slot {
                identity: ConnectionIdentity {
                    revision: 8,
                    enabled: true,
                    template: None,
                },
                // observe_committed 的身份变化分支：新修订 + 旧操作仍在收束（Closing）。
                revision: 8,
                state: AcpAuthState::Closing {
                    operation_id: "op".into(),
                    failure: None,
                },
                usage: None,
                last_successful_usage: None,
                quota_identity: "identity-8".into(),
                quota_restrictions: Vec::new(),
                quota_recovery: Default::default(),
                initial_configuration: None,
                config_cache_loaded: false,
                configuration_stale: false,
                discard_configuration_from: None,
                configuration_retry_at: 0,
                connection_requested: false,
                retired: false,
                connection: None,
                background_scheduled: false,
                lifecycle: Default::default(),
                operation: Some(operation(3, 7, crate::AcpAuthAction::QueryUsage)),
            },
        );
        let snapshot = registry.snapshot();
        let account = &snapshot.accounts[0];
        assert_eq!(account.connection_revision, 8);
        // 当前修订与活动操作修订可以不同：保留旧操作的真实类型与修订，不误写新连接。
        assert_eq!(
            account.active_operation,
            Some(AcpAuthActiveOperation {
                operation_id: "op".into(),
                connection_revision: 7,
                action: crate::AcpAuthAction::QueryUsage,
            })
        );
    }

    #[test]
    fn finishing_or_lacking_an_operation_clears_the_projection() {
        let mut finishing = slot(
            AcpAuthState::Verifying {
                operation_id: "op".into(),
            },
            None,
        );
        finishing.finish_operation(
            3,
            7,
            AcpAuthState::Verified {
                checked_at: 20,
                server: None,
            },
            None,
            None,
        );
        assert_eq!(finishing.active_operation(), None);

        let mut registry = Registry::default();
        let mut idle = slot(AcpAuthState::Unchecked, None);
        idle.operation = None;
        registry.slots.insert("account".into(), idle);
        let snapshot = registry.snapshot();
        assert_eq!(snapshot.accounts[0].active_operation, None);
    }

    #[test]
    fn completion_preserves_usage_without_an_explicit_refresh() {
        let previous = observation(10, AcpUsageState::Unavailable);
        let mut slot = slot(
            AcpAuthState::Checking {
                operation_id: "op".into(),
            },
            Some(previous.clone()),
        );
        assert_eq!(
            slot.finish_operation(
                3,
                7,
                AcpAuthState::Verified {
                    checked_at: 20,
                    server: None,
                },
                None,
                None,
            ),
            Some((false, false))
        );
        assert_eq!(slot.usage, Some(previous));
        assert!(slot.operation.is_none());
    }

    #[test]
    fn matching_refresh_replaces_usage_but_cancellation_does_not() {
        let previous = observation(10, AcpUsageState::Unavailable);
        let refreshed = observation(
            20,
            AcpUsageState::Failed {
                code: AcpUsageFailureCode::Query,
            },
        );
        let mut active = slot(
            AcpAuthState::Verifying {
                operation_id: "op".into(),
            },
            Some(previous.clone()),
        );
        active.finish_operation(
            3,
            7,
            AcpAuthState::Verified {
                checked_at: 20,
                server: None,
            },
            Some(refreshed.clone()),
            None,
        );
        assert_eq!(active.usage, Some(refreshed.clone()));

        let mut cancelling = slot(
            AcpAuthState::Cancelling {
                operation_id: "op".into(),
            },
            Some(previous.clone()),
        );
        cancelling.finish_operation(
            3,
            7,
            AcpAuthState::Verified {
                checked_at: 20,
                server: None,
            },
            Some(refreshed),
            None,
        );
        assert_eq!(cancelling.state, AcpAuthState::Cancelled);
        assert_eq!(cancelling.usage, Some(previous));
    }

    #[test]
    fn stale_connection_completion_does_not_publish_usage() {
        let refreshed = observation(
            20,
            AcpUsageState::Failed {
                code: AcpUsageFailureCode::Query,
            },
        );
        let mut stale = slot(
            AcpAuthState::Verifying {
                operation_id: "op".into(),
            },
            None,
        );
        stale.finish_operation(
            3,
            6,
            AcpAuthState::Verified {
                checked_at: 20,
                server: None,
            },
            Some(refreshed),
            None,
        );
        assert_eq!(stale.state, AcpAuthState::Unchecked);
        assert_eq!(stale.usage, None);
        assert!(stale.operation.is_none());
    }

    #[test]
    fn query_usage_on_ready_verified_preserves_verified_across_cancel_and_query_failure() {
        use crate::{AcpAuthFailureCode, AcpAuthStage, AcpConnectionState};

        let previous = observation(10, AcpUsageState::Unavailable);
        let mut active = slot(
            AcpAuthState::Verified {
                checked_at: 5,
                server: None,
            },
            Some(previous.clone()),
        );
        active.lifecycle.state = AcpConnectionState::Ready;
        if let Some(op) = active.operation.as_ref() {
            op.cancel_requested.store(true, Ordering::Release);
        }
        active.finish_operation(
            3,
            7,
            AcpAuthState::Verified {
                checked_at: 20,
                server: None,
            },
            None,
            None,
        );
        assert!(matches!(
            active.state,
            AcpAuthState::Verified { checked_at: 5, .. }
        ));
        assert_eq!(active.usage, Some(previous));

        let mut query_fail = slot(
            AcpAuthState::Verified {
                checked_at: 5,
                server: None,
            },
            None,
        );
        query_fail.lifecycle.state = AcpConnectionState::Ready;
        query_fail.finish_operation(
            3,
            7,
            AcpAuthState::Failed {
                failure: AcpAuthFailure {
                    code: AcpAuthFailureCode::Probe,
                    stage: AcpAuthStage::Probe,
                    message: "safe".into(),
                    retryable: true,
                },
            },
            None,
            None,
        );
        assert!(matches!(
            query_fail.state,
            AcpAuthState::Verified { checked_at: 5, .. }
        ));
        assert!(matches!(
            query_fail.usage,
            Some(AcpUsageObservation {
                state: AcpUsageState::Failed {
                    code: AcpUsageFailureCode::Query
                },
                ..
            })
        ));

        for (code, stage) in [
            (AcpAuthFailureCode::Transport, AcpAuthStage::Initialize),
            (AcpAuthFailureCode::Cleanup, AcpAuthStage::Close),
            (AcpAuthFailureCode::Cleanup, AcpAuthStage::Cleanup),
        ] {
            let mut fatal = slot(
                AcpAuthState::Verified {
                    checked_at: 5,
                    server: None,
                },
                None,
            );
            fatal.lifecycle.state = AcpConnectionState::Ready;
            let expected = AcpAuthState::Failed {
                failure: AcpAuthFailure {
                    code,
                    stage,
                    message: "safe".into(),
                    retryable: true,
                },
            };
            fatal.finish_operation(3, 7, expected.clone(), None, None);
            assert_eq!(fatal.state, expected);
        }
    }

    #[test]
    fn accepted_cancel_wins_business_results_but_preserves_cleanup_failure() {
        use crate::{AcpAuthFailureCode, AcpAuthStage};
        for stage in [
            AcpAuthStage::Authenticate,
            AcpAuthStage::Probe,
            AcpAuthStage::Close,
            AcpAuthStage::Cleanup,
        ] {
            let mut cancelling = slot(
                AcpAuthState::Cancelling {
                    operation_id: "op".into(),
                },
                None,
            );
            let failure = AcpAuthState::Failed {
                failure: AcpAuthFailure {
                    code: AcpAuthFailureCode::Transport,
                    stage,
                    message: "safe".into(),
                    retryable: true,
                },
            };
            cancelling.finish_operation(3, 7, failure.clone(), None, None);
            assert_eq!(
                cancelling.state,
                if matches!(stage, AcpAuthStage::Close | AcpAuthStage::Cleanup) {
                    failure
                } else {
                    AcpAuthState::Cancelled
                }
            );
            assert!(cancelling.operation.is_none());
        }
    }

    #[test]
    fn quota_outcome_updates_preserve_on_failure_and_auth_invalidation_clear_on_recovery() {
        use super::super::quota::QuotaOutcome;
        use super::super::strategy::QuotaReportVerdict;
        use crate::{
            AccountQuotaRestrictionReason, AcpAuthFailureCode, AcpAuthStage, AcpConnectionState,
        };

        let mut exhausted = slot(
            AcpAuthState::Verified {
                checked_at: 5,
                server: None,
            },
            None,
        );
        exhausted.lifecycle.state = AcpConnectionState::Ready;
        assert_eq!(
            exhausted.finish_operation(
                3,
                7,
                AcpAuthState::Verified {
                    checked_at: 100,
                    server: None,
                },
                Some(observation(
                    100,
                    AcpUsageState::Ready { groups: Vec::new() }
                )),
                Some(QuotaOutcome::Report(QuotaReportVerdict::AllExhausted {
                    next_reset_at: Some(500),
                })),
            ),
            Some((false, true))
        );
        assert_eq!(exhausted.quota_restrictions.len(), 1);
        assert_eq!(
            exhausted.quota_restrictions[0].reason,
            AccountQuotaRestrictionReason::Exhausted
        );
        assert_eq!(exhausted.quota_restrictions[0].next_check_at, Some(500));
        assert_eq!(exhausted.quota_recovery.next_attempt_at, Some(500));
        assert_eq!(exhausted.last_successful_usage, None);

        let prior_ready = exhausted.usage.clone();
        let failed_timeout = observation(
            500,
            AcpUsageState::Failed {
                code: AcpUsageFailureCode::Timeout,
            },
        );
        // Transient query failure keeps restriction, exposes actual backoff in next_check_at,
        // reports the current failure in `usage`, and retains prior Ready in `last_successful_usage`.
        exhausted.operation = Some(operation(4, 7, crate::AcpAuthAction::QueryUsage));
        assert_eq!(
            exhausted.finish_operation(
                4,
                7,
                AcpAuthState::Failed {
                    failure: AcpAuthFailure {
                        code: AcpAuthFailureCode::Probe,
                        stage: AcpAuthStage::Probe,
                        message: "safe".into(),
                        retryable: true,
                    },
                },
                Some(failed_timeout.clone()),
                Some(QuotaOutcome::TransientFailure),
            ),
            Some((false, true))
        );
        assert_eq!(exhausted.usage, Some(failed_timeout));
        assert_eq!(exhausted.last_successful_usage, prior_ready);
        assert_eq!(exhausted.quota_restrictions.len(), 1);
        assert_eq!(exhausted.quota_recovery.next_attempt_at, Some(560));
        assert_eq!(exhausted.quota_restrictions[0].next_check_at, Some(560));

        // Consecutive Unavailable keeps the original Ready observation in `last_successful_usage`.
        let unavailable = observation(510, AcpUsageState::Unavailable);
        exhausted.operation = Some(operation(401, 7, crate::AcpAuthAction::QueryUsage));
        exhausted.finish_operation(
            401,
            7,
            AcpAuthState::Verified {
                checked_at: 510,
                server: None,
            },
            Some(unavailable.clone()),
            Some(QuotaOutcome::TransientFailure),
        );
        assert_eq!(exhausted.usage, Some(unavailable));
        assert_eq!(exhausted.last_successful_usage, prior_ready);
        assert_eq!(exhausted.quota_recovery.next_attempt_at, Some(630));
        assert_eq!(exhausted.quota_restrictions[0].next_check_at, Some(630));

        // Cancelling a manual QueryUsage before next_attempt_at keeps the scheduled deadline.
        let manual_cancel = operation(40, 7, crate::AcpAuthAction::QueryUsage);
        manual_cancel
            .cancel_requested
            .store(true, Ordering::Release);
        exhausted.operation = Some(manual_cancel);
        assert_eq!(
            exhausted.finish_operation(
                40,
                7,
                AcpAuthState::Cancelled,
                Some(observation(
                    520,
                    AcpUsageState::Failed {
                        code: AcpUsageFailureCode::Query,
                    },
                )),
                None,
            ),
            Some((false, false))
        );
        assert_eq!(exhausted.quota_recovery.next_attempt_at, Some(630));
        assert_eq!(exhausted.quota_restrictions[0].next_check_at, Some(630));

        // Cancelling a due background recheck backs off instead of spinning immediately.
        let before_recheck_cancel = unix_seconds();
        let mut recheck_cancel =
            Arc::try_unwrap(operation(42, 7, crate::AcpAuthAction::QueryUsage))
                .ok()
                .unwrap();
        recheck_cancel.is_quota_recheck = true;
        recheck_cancel
            .cancel_requested
            .store(true, Ordering::Release);
        exhausted.operation = Some(Arc::new(recheck_cancel));
        exhausted.quota_recovery.next_attempt_at = Some(before_recheck_cancel);
        assert_eq!(
            exhausted.finish_operation(42, 7, AcpAuthState::Cancelled, None, None),
            Some((false, true))
        );
        assert_eq!(exhausted.quota_restrictions.len(), 1);
        assert_eq!(
            exhausted.quota_restrictions[0].next_check_at,
            exhausted.quota_recovery.next_attempt_at
        );
        assert!(
            exhausted.quota_recovery.next_attempt_at.unwrap() >= before_recheck_cancel + 240,
            "cancelled due background recheck must advance backoff"
        );

        // Auth-invalidating transport failure without a new usage_update must back off from now,
        // not from the stale self.usage.checked_at timestamp.
        let before_transport_fail = unix_seconds();
        exhausted.operation = Some(operation(41, 7, crate::AcpAuthAction::QueryUsage));
        assert_eq!(
            exhausted.finish_operation(
                41,
                7,
                AcpAuthState::Failed {
                    failure: AcpAuthFailure {
                        code: AcpAuthFailureCode::Transport,
                        stage: AcpAuthStage::Probe,
                        message: "safe".into(),
                        retryable: true,
                    },
                },
                None,
                Some(QuotaOutcome::TransientFailure),
            ),
            Some((false, true))
        );
        assert_eq!(exhausted.quota_restrictions.len(), 1);
        assert_eq!(
            exhausted.quota_restrictions[0].next_check_at,
            exhausted.quota_recovery.next_attempt_at
        );
        assert!(
            exhausted.quota_recovery.next_attempt_at.unwrap() >= before_transport_fail + 480,
            "backoff must anchor at failure time rather than stale usage.checked_at"
        );

        // Stale connection revision completion must not clear the current restriction.
        exhausted.operation = Some(operation(5, 6, crate::AcpAuthAction::QueryUsage));
        exhausted.finish_operation(
            5,
            6,
            AcpAuthState::Verified {
                checked_at: 600,
                server: None,
            },
            None,
            Some(QuotaOutcome::Report(QuotaReportVerdict::HasRemaining)),
        );
        assert_eq!(exhausted.quota_restrictions.len(), 1);

        // Background recheck aborted on Required must KEEP the restriction and pause recovery.
        let aborted_op = operation(6, 7, crate::AcpAuthAction::QueryUsage);
        aborted_op
            .auth_required_aborted
            .store(true, Ordering::Release);
        aborted_op.cancel.cancel();
        exhausted.operation = Some(aborted_op);
        exhausted.finish_operation(
            6,
            7,
            AcpAuthState::Failed {
                failure: AcpAuthFailure {
                    code: AcpAuthFailureCode::Authentication,
                    stage: AcpAuthStage::Authenticate,
                    message: "safe".into(),
                    retryable: true,
                },
            },
            None,
            Some(QuotaOutcome::AuthInvalidated),
        );
        assert_eq!(exhausted.quota_restrictions.len(), 1);
        assert!(exhausted.quota_recovery.paused);
        assert_eq!(exhausted.quota_recovery.next_attempt_at, None);
        assert_eq!(exhausted.quota_restrictions[0].next_check_at, None);

        // Cancelling a manual QueryUsage while paused must keep it paused.
        let paused_cancel = operation(60, 7, crate::AcpAuthAction::QueryUsage);
        paused_cancel
            .cancel_requested
            .store(true, Ordering::Release);
        exhausted.operation = Some(paused_cancel);
        assert_eq!(
            exhausted.finish_operation(60, 7, AcpAuthState::Cancelled, None, None),
            Some((false, false))
        );
        assert!(exhausted.quota_recovery.paused);
        assert_eq!(exhausted.quota_restrictions[0].next_check_at, None);

        // Restoring auth via Check unpauses recovery and schedules an immediate recheck.
        exhausted.operation = Some(operation(7, 7, crate::AcpAuthAction::Check));
        exhausted.finish_operation(
            7,
            7,
            AcpAuthState::Verified {
                checked_at: 700,
                server: None,
            },
            None,
            None,
        );
        assert!(!exhausted.quota_recovery.paused);
        assert_eq!(exhausted.quota_restrictions.len(), 1);
        assert!(exhausted.quota_recovery.next_attempt_at.is_some());
        assert_eq!(
            exhausted.quota_restrictions[0].next_check_at,
            exhausted.quota_recovery.next_attempt_at
        );

        // NotApplicable on the same connection clears last_successful_usage and pauses restriction.
        let not_applicable = observation(710, AcpUsageState::NotApplicable);
        exhausted.operation = Some(operation(8, 7, crate::AcpAuthAction::QueryUsage));
        exhausted.finish_operation(
            8,
            7,
            AcpAuthState::Verified {
                checked_at: 710,
                server: None,
            },
            Some(not_applicable.clone()),
            Some(QuotaOutcome::PauseRecovery),
        );
        assert_eq!(exhausted.usage, Some(not_applicable));
        assert_eq!(exhausted.last_successful_usage, None);
        assert!(exhausted.quota_recovery.paused);
        assert_eq!(exhausted.quota_restrictions.len(), 1);
        assert_eq!(exhausted.quota_restrictions[0].next_check_at, None);

        // A new Ready reading clears restriction and keeps last_successful_usage empty.
        let fresh_ready = observation(720, AcpUsageState::Ready { groups: Vec::new() });
        exhausted.operation = Some(operation(9, 7, crate::AcpAuthAction::QueryUsage));
        exhausted.finish_operation(
            9,
            7,
            AcpAuthState::Verified {
                checked_at: 720,
                server: None,
            },
            Some(fresh_ready.clone()),
            Some(QuotaOutcome::Report(QuotaReportVerdict::HasRemaining)),
        );
        assert_eq!(exhausted.usage, Some(fresh_ready));
        assert_eq!(exhausted.last_successful_usage, None);
        assert!(exhausted.quota_restrictions.is_empty());
        assert!(!exhausted.quota_recovery.is_active());
    }

    #[tokio::test]
    async fn observe_committed_keeps_restriction_on_toggle_and_clears_on_connection_change_or_delete()
    -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = crate::studio::paths::StudioPaths::from_home(temp.path().to_path_buf());
        let config_paths = crate::config::ConfigPaths::from_config_dir(temp.path());
        let config_store =
            crate::config::ConfigStore::new(config_paths, crate::config::test_config_environment());
        let config_runtime = crate::config::ConfigRuntime::initialize_current_for_test(
            config_store,
            crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
        )?;
        let settings = pl_studio_storage::settings::SettingsStore::load(
            paths.settings_file(),
            pl_studio_migration::settings::migration::load_document,
        )
        .await?;
        let inner = AcpAccountInner::new(
            paths,
            settings,
            config_runtime,
            pl_remote_helper::Executor::local()?,
            crate::host_mcp_assets::HostMcpSource::External,
        );

        let base_def = crate::config::AcpServiceDefinition {
            id: "a".into(),
            display_name: "A".into(),
            enabled: true,
            launch: crate::config::AcpLaunch::Command {
                command: "agy".into(),
                args: vec!["acp".into()],
            },
            env: Default::default(),
            billing_policy: None,
        };
        let snapshot_of =
            |revision: u64, def: Option<(crate::config::AcpServiceDefinition, u64)>| {
                let mut definitions = BTreeMap::new();
                if let Some((definition, connection_revision)) = def {
                    definitions.insert(
                        definition.id.clone(),
                        AcpDefinitionEntry {
                            definition,
                            document_revision: revision,
                            connection_revision,
                        },
                    );
                }
                AcpDefinitionsSnapshot {
                    revision,
                    definitions,
                    diagnostics: Vec::new(),
                }
            };

        inner.observe_committed(1, &snapshot_of(1, Some((base_def.clone(), 1))));
        {
            let mut registry = inner.lock();
            let slot = registry.slots.get_mut("a").unwrap();
            slot.usage = Some(observation(
                100,
                AcpUsageState::Failed {
                    code: AcpUsageFailureCode::Timeout,
                },
            ));
            slot.last_successful_usage =
                Some(observation(90, AcpUsageState::Ready { groups: Vec::new() }));
            slot.quota_restrictions
                .push(exhausted_restriction(Some(9_000)));
            slot.quota_recovery.paused = true;
        }
        let runtime = super::super::admission::AcpAccountRuntime {
            inner: Arc::new(inner),
        };
        assert!(runtime.quota_blocked("a", "any-model"));
        assert!(!runtime.quota_blocked("acp:a", "any-model"));

        // Rename keeps restriction and does not dirty persistence.
        let mut renamed = base_def.clone();
        renamed.display_name = "Renamed".into();
        runtime
            .inner
            .observe_committed(2, &snapshot_of(2, Some((renamed, 1))));
        assert!(runtime.quota_blocked("a", "any-model"));
        assert_eq!(runtime.inner.lock().quota_persist_seq, 0);

        // Disable preserves restriction (still blocked if queried directly).
        let mut disabled = base_def.clone();
        disabled.enabled = false;
        runtime
            .inner
            .observe_committed(3, &snapshot_of(3, Some((disabled, 1))));
        assert!(runtime.quota_blocked("a", "any-model"));
        assert!(runtime.inner.lock().slots["a"].quota_recovery.paused);

        // Re-enable preserves restriction and clears pause for recheck.
        runtime
            .inner
            .observe_committed(4, &snapshot_of(4, Some((base_def.clone(), 1))));
        assert!(runtime.quota_blocked("a", "any-model"));
        {
            let registry = runtime.inner.lock();
            let slot = &registry.slots["a"];
            assert!(!slot.quota_recovery.paused);
            assert_eq!(
                slot.quota_restrictions[0].next_check_at,
                slot.quota_recovery.next_attempt_at
            );
            assert_eq!(registry.quota_persist_seq, 1);
        }

        // Connection/env change clears restriction and dirties persistence.
        let mut changed_env = base_def.clone();
        changed_env.env.insert("HOME".into(), "/tmp/other".into());
        runtime
            .inner
            .observe_committed(5, &snapshot_of(5, Some((changed_env.clone(), 2))));
        assert!(!runtime.quota_blocked("a", "any-model"));
        {
            let registry = runtime.inner.lock();
            let slot = &registry.slots["a"];
            assert!(slot.quota_restrictions.is_empty());
            assert_eq!(slot.last_successful_usage, None);
            assert_eq!(registry.quota_persist_seq, 2);
        }

        // Re-seed restriction, then delete and re-add identical launch/env: must start clean.
        runtime
            .inner
            .lock()
            .slots
            .get_mut("a")
            .unwrap()
            .quota_restrictions
            .push(exhausted_restriction(Some(9_000)));
        runtime.inner.observe_committed(6, &snapshot_of(6, None));
        assert!(!runtime.quota_blocked("a", "any-model"));
        assert_eq!(runtime.inner.lock().quota_persist_seq, 3);
        runtime
            .inner
            .observe_committed(7, &snapshot_of(7, Some((changed_env, 3))));
        assert!(!runtime.quota_blocked("a", "any-model"));
        assert!(
            runtime.inner.lock().slots["a"]
                .quota_restrictions
                .is_empty()
        );
        Ok(())
    }
}
