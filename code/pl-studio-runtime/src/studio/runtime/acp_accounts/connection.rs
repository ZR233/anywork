//! 账户连接代次持有唯一进程和 SDK join；认证槽位与业务成员仅租用它。
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Weak};

use anyhow::{Result, ensure};
use futures::FutureExt;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use pl_acp_install::acp_ops::AcpTaskSlot;

use super::admission::AcpAccountRuntime;
use super::mapping::AcpFailure;
use super::mapping::{prepare_failure, prepare_probe_dir};
use super::registry::AcpAccountInner;
use crate::config::AcpServiceDefinition;
use crate::studio::runtime::acp_business::AcpResources;
use crate::studio::runtime::acp_launch::AcpThroughputSource;
use crate::studio::runtime::acp_worker::{
    AcpSpawnError, AcpSpawnRequest, AcpWorker, PROCESS_CLEANUP_LIMIT, Reclaim,
};
use crate::studio::runtime::state_cell::{AsyncStateCell, StateCell};
use crate::{AcpAuthFailureCode, AcpAuthStage, AcpConnectionState};

#[derive(Clone)]
pub(crate) struct PreparedConnection {
    pub(crate) protocol: pl_acp::connection::Connection,
    pub(crate) probe_dir: PathBuf,
    pub(crate) expected_version: Option<String>,
    pub(super) installation_id: Option<String>,
    pub(super) usage_command: Option<Arc<AcpSpawnRequest>>,
    pub(in crate::studio::runtime) throughput_source: Option<AcpThroughputSource>,
}

const LEASE_ACTIVE: u8 = 0;
const LEASE_SETTLED: u8 = 1;
const LEASE_ABANDONED: u8 = 2;

struct MemberLeaseRecord {
    lease_id: u64,
    member: Weak<AcpResources>,
    state: Arc<AtomicU8>,
}

#[derive(Default)]
struct MemberRegistry {
    next_lease_id: u64,
    closing: bool,
    abandoned_unsettled: bool,
    leases: Vec<MemberLeaseRecord>,
}

impl MemberRegistry {
    /// Removes explicitly settled leases and folds abnormally dropped (`LEASE_ABANDONED`) leases
    /// into `abandoned_unsettled` without ever upgrading a `Weak<AcpResources>` under the lock.
    fn prune_without_upgrade(&mut self) {
        self.leases
            .retain(|record| match record.state.load(Ordering::Acquire) {
                LEASE_SETTLED => false,
                LEASE_ABANDONED => {
                    self.abandoned_unsettled = true;
                    false
                }
                _ => true,
            });
    }
}

/// RAII lease held by an [`AcpResources`] thread on its backing [`AccountConnection`].
///
/// `AccountConnection` keeps only [`Weak`] member pointers plus an explicit atomic lease state,
/// so dropping the owning `Session -> Agent -> AcpThread` can never leak via a strong `Arc`
/// cycle, and [`Drop`] never acquires `AccountConnection::members` (eliminating lock re-entrancy).
pub(crate) struct AccountConnectionLease {
    account: Arc<AccountConnection>,
    lease_id: u64,
    state: Arc<AtomicU8>,
}

impl AccountConnectionLease {
    pub(crate) fn account(&self) -> &Arc<AccountConnection> {
        &self.account
    }

    /// Explicitly confirms local member close settlement outside member/connection locks.
    pub(crate) fn settle(self) {
        self.state.store(LEASE_SETTLED, Ordering::Release);
        self.account.settle_member_lease(self.lease_id);
    }
}

impl Drop for AccountConnectionLease {
    fn drop(&mut self) {
        // Non-blocking notification only: never acquire `self.account.members` in Drop.
        if self
            .state
            .compare_exchange(
                LEASE_ACTIVE,
                LEASE_ABANDONED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            self.account.notify_member_close_changed();
            self.account.retirement_wake.notify_one();
        }
    }
}

pub(crate) struct AccountConnection {
    pub(super) account_id: String,
    pub(super) revision: u64,
    cancel: CancellationToken,
    pub(super) cleanup: pl_acp::auth::CleanupBudget,
    ready: watch::Receiver<Option<Result<PreparedConnection, AcpFailure>>>,
    protocol: StateCell<Option<pl_acp::connection::Connection>>,
    members: StateCell<MemberRegistry>,
    // Even after a member closes, the official process can retain its helper image.
    mcp_source: crate::host_mcp_assets::HostMcpSource,
    frontend: AsyncStateCell<Frontend>,
    join: AcpTaskSlot,
    pub(super) settled: AtomicBool,
    pub(super) supervisor_finished: AtomicBool,
    pub(super) failure: StateCell<Option<AcpFailure>>,
    pub(super) initialized_at: StateCell<Option<tokio::time::Instant>>,
    pub(super) installed_version: StateCell<Option<String>>,
    pub(super) pending_upgrade_version: StateCell<Option<String>>,
    pub(super) launch_now: tokio::sync::Notify,
    retirement_wake: Arc<tokio::sync::Notify>,
    issue: StateCell<Option<String>>,
    retry: tokio::sync::Notify,
    member_close_changed: tokio::sync::Notify,
}

#[derive(Default)]
struct Frontend {
    asset: Option<crate::host_mcp_assets::HostMcpAsset>,
    preparation: Option<JoinHandle<Result<crate::host_mcp_assets::HostMcpAsset, String>>>,
}

impl AccountConnection {
    pub(super) fn is_closing(&self) -> bool {
        self.cancel.is_cancelled()
            || self
                .protocol
                .lock()
                .as_ref()
                .is_some_and(pl_acp::connection::Connection::is_closed)
    }
    pub(crate) fn signal_cancel(&self) {
        let retry = self.cancel.is_cancelled();
        self.close_members();
        if retry {
            self.retry.notify_one();
        }
    }

    fn close_members(&self) {
        self.cancel.cancel();
        if let Some(protocol) = self.protocol.lock().as_ref() {
            protocol.cancel();
        }
        // Seal new attachments under the same lock and collect upgraded strong references
        // strictly so they are used and dropped OUTSIDE `members.lock()`.
        let members: Vec<Arc<AcpResources>> = {
            let mut registry = self.members.lock();
            registry.closing = true;
            registry.prune_without_upgrade();
            registry
                .leases
                .iter()
                .filter_map(|record| record.member.upgrade())
                .collect()
        };
        for member in members {
            member.begin_close(crate::session::ClosePurpose::Preserve);
        }
    }

    pub(crate) fn attach(
        self: &Arc<Self>,
        member: &Arc<AcpResources>,
    ) -> Result<AccountConnectionLease> {
        let mut registry = self.members.lock();
        ensure!(
            !registry.closing && !self.cancel.is_cancelled(),
            "ACP account connection is closing"
        );
        registry.prune_without_upgrade();
        let lease_id = registry.next_lease_id;
        registry.next_lease_id = registry.next_lease_id.wrapping_add(1);
        let state = Arc::new(AtomicU8::new(LEASE_ACTIVE));
        registry.leases.push(MemberLeaseRecord {
            lease_id,
            member: Arc::downgrade(member),
            state: Arc::clone(&state),
        });
        Ok(AccountConnectionLease {
            account: Arc::clone(self),
            lease_id,
            state,
        })
    }

    /// 在持 `members` 锁期间检查活跃成员并在非空时原子写入待升级目标版本，避免与成员关闭发生竞态，
    /// 且不在持锁内提升或释放任何 `Arc<AcpResources>`。
    pub(super) fn mark_pending_upgrade_if_active(&self, version: &str) -> bool {
        let mut registry = self.members.lock();
        registry.prune_without_upgrade();
        if registry.leases.is_empty() {
            return false;
        }
        *self.pending_upgrade_version.lock() = Some(version.to_owned());
        true
    }

    /// 显式结算指定租约（幂等），并在最后活跃成员结算且存在待升级版本时触发连接退役。
    pub(crate) fn settle_member_lease(&self, lease_id: u64) {
        let should_cancel = {
            let mut registry = self.members.lock();
            registry.leases.retain(|record| record.lease_id != lease_id);
            registry.prune_without_upgrade();
            if !registry.leases.is_empty() {
                false
            } else {
                self.pending_upgrade_version.lock().is_some()
            }
        };
        // The retirement supervisor is the sole waiter at this phase. Keep a permit
        // if the close finished between its last snapshot and registering the wait.
        self.notify_member_close_changed();
        if should_cancel {
            self.signal_cancel();
            self.retirement_wake.notify_one();
        }
    }

    pub(crate) fn notify_member_close_changed(&self) {
        self.member_close_changed.notify_one();
    }

    pub(crate) async fn frontend(&self) -> Result<crate::host_mcp_assets::HostMcpAsset> {
        let mut frontend = self.frontend.lock().await;
        ensure!(!self.is_closing(), "ACP account connection is closing");
        if let Some(asset) = frontend.asset.as_ref() {
            return Ok(asset.clone());
        }
        if frontend.preparation.is_none() {
            let source = self.mcp_source.clone();
            frontend.preparation = Some(tokio::spawn(async move {
                crate::host_mcp_assets::prepare(source)
                    .await
                    .map_err(|error| error.to_string())
            }));
        }
        // Borrow the original join in its owner. A cancelled session/waiter cannot detach it
        // or start another materialization while that preparation is still in flight.
        let result = frontend
            .preparation
            .as_mut()
            .expect("registered preparation")
            .await;
        frontend.preparation.take();
        let asset = result
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
            .map_err(anyhow::Error::msg)?;
        frontend.asset = Some(asset.clone());
        ensure!(!self.is_closing(), "ACP account connection is closing");
        Ok(asset)
    }

    async fn close_frontend(&self) {
        let mut frontend = self.frontend.lock().await;
        if let Some(preparation) = frontend.preparation.as_mut() {
            if !matches!(preparation.await, Ok(Ok(_))) {
                *self.issue.lock() = Some("ACP Host MCP preparation failed during shutdown".into());
            }
            frontend.preparation.take();
        }
        frontend.asset.take();
    }

    async fn launched(&self) -> Result<PreparedConnection, AcpFailure> {
        let mut ready = self.ready.clone();
        loop {
            if let Some(result) = ready.borrow_and_update().clone() {
                return result;
            }
            if ready.changed().await.is_err() {
                return Err(closed_failure());
            }
        }
    }

    pub(super) async fn prepared(&self) -> Result<PreparedConnection, AcpFailure> {
        let prepared = self.launched().await?;
        prepared.protocol.initialized().await.map_err(|error| {
            super::mapping::map_auth_error(&pl_acp::auth::AuthError::from_connection(error))
        })?;
        Ok(prepared)
    }

    pub(crate) async fn ready_business(
        &self,
    ) -> Result<PreparedConnection, crate::AcpBusinessFailure> {
        self.launched().await.map_err(|failure| {
            use crate::{AcpBusinessFailure, AcpBusinessFailureKind as Kind};
            let kind = match failure.code {
                AcpAuthFailureCode::PreparationRequired => Kind::InstallRequired,
                AcpAuthFailureCode::InstallationInvalid => Kind::InstallationInvalid,
                AcpAuthFailureCode::UnsupportedPlatform => Kind::UnsupportedPlatform,
                AcpAuthFailureCode::MissingExecutable => Kind::MissingExecutable,
                AcpAuthFailureCode::ServerVersionMismatch => Kind::ServerVersionMismatch,
                AcpAuthFailureCode::UnsupportedVersion => Kind::UnsupportedVersion,
                AcpAuthFailureCode::Cancelled => Kind::Cancelled,
                AcpAuthFailureCode::Io => Kind::Io,
                _ => Kind::Preparation,
            };
            AcpBusinessFailure {
                kind,
                message: failure.failure().message,
                rpc_code: None,
                rpc_data: None,
                auth_methods: Vec::new(),
            }
        })
    }

    /// Borrow the original join; cancelling a waiter never detaches its supervisor.
    pub(super) async fn wait(&self) -> Result<()> {
        let task = self.join.completion().ok_or_else(|| {
            anyhow::anyhow!("ACP connection supervisor did not confirm resource cleanup")
        })?;
        self.observe_join(task.join().await)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) async fn close(&self) -> Result<()> {
        self.close_until(self.cleanup.deadline()).await
    }

    /// Cancel and join through one shared deadline. Timeout drops only this waiter.
    pub(super) async fn close_until(&self, deadline: tokio::time::Instant) -> Result<()> {
        self.signal_cancel();
        let task = self.join.completion().ok_or_else(|| {
            anyhow::anyhow!("ACP connection supervisor did not confirm resource cleanup")
        })?;
        let Some(joined) = task.join_until(deadline).await else {
            tracing::warn!(
                owner = "acpAccountConnection",
                connection_revision = self.revision,
                "ACP connection supervisor remains pending"
            );
            return Err(anyhow::anyhow!("ACP connection supervisor remains pending"));
        };
        self.observe_join(joined)
    }

    fn observe_join(&self, joined: Result<Arc<()>, Arc<tokio::task::JoinError>>) -> Result<()> {
        if self.join.claim_observation() {
            self.retirement_wake.notify_one();
        }
        joined?;
        if let Some(issue) = self.issue.lock().clone() {
            anyhow::bail!(issue);
        }
        ensure!(
            self.settled.load(Ordering::Acquire),
            "ACP connection supervisor did not confirm resource cleanup"
        );
        Ok(())
    }
}

fn closed_failure() -> AcpFailure {
    AcpFailure {
        code: AcpAuthFailureCode::Transport,
        stage: AcpAuthStage::Initialize,
        retryable: true,
    }
}

impl AcpAccountRuntime {
    pub(crate) fn connection(
        &self,
        definition: &AcpServiceDefinition,
    ) -> Result<Arc<AccountConnection>> {
        self.connection_with_mode(definition, false)
    }

    pub(crate) fn acquire_for_business(
        &self,
        definition: &AcpServiceDefinition,
    ) -> Result<Arc<AccountConnection>> {
        self.connection_with_mode(definition, true)
    }

    fn connection_with_mode(
        &self,
        definition: &AcpServiceDefinition,
        wake_backoff: bool,
    ) -> Result<Arc<AccountConnection>> {
        let inner = self.inner.clone();
        let (connection, changed) = self.inner.config.with_acp_snapshot(|_, snapshot| {
            let entry = snapshot
                .definitions
                .get(&definition.id)
                .ok_or_else(|| anyhow::anyhow!("ACP account was removed"))?;
            ensure!(
                entry.definition.enabled
                    && entry.definition.launch == definition.launch
                    && entry.definition.env == definition.env,
                "ACP account definition changed"
            );
            let mut registry = inner.lock();
            ensure!(!registry.closed, "ACP runtime is closing");
            let slot = registry
                .slots
                .get_mut(&definition.id)
                .ok_or_else(|| anyhow::anyhow!("ACP account is unavailable"))?;
            ensure!(
                !slot.retired && slot.revision == entry.connection_revision,
                "ACP account is stale"
            );
            let mut changed = false;
            if wake_backoff {
                slot.lifecycle.retry_at = None;
                slot.connection_requested = true;
            }
            let start_at = if wake_backoff {
                None
            } else {
                slot.lifecycle.retry_at
            };
            if let Some(connection) = slot.connection.as_ref().cloned() {
                if !connection.is_closing() && connection.revision == entry.connection_revision {
                    if wake_backoff {
                        connection.launch_now.notify_one();
                        if matches!(
                            slot.lifecycle.state,
                            AcpConnectionState::Retrying { .. } | AcpConnectionState::Stopped
                        ) {
                            slot.lifecycle.state = AcpConnectionState::Starting;
                            registry.bump();
                            changed = true;
                        }
                    }
                    return Ok((connection, changed));
                }
                connection.retry.notify_one();
                if !connection.settled.load(Ordering::Acquire) {
                    // Keep the explicit retry on the original closing owner, rather than
                    // releasing its auth slot or overlapping a second process.
                    return Ok((connection, false));
                }
            }
            let mut previous: Vec<_> = registry
                .retiring
                .iter()
                .filter(|connection| connection.account_id == definition.id)
                .cloned()
                .collect();
            if let Some(connection) = registry
                .slots
                .get_mut(&definition.id)
                .and_then(|slot| slot.connection.take())
            {
                previous.push(connection.clone());
                registry.retiring.push(connection);
            }
            if wake_backoff
                && let Some(slot) = registry.slots.get_mut(&definition.id)
                && matches!(
                    slot.lifecycle.state,
                    AcpConnectionState::Retrying { .. } | AcpConnectionState::Stopped
                )
            {
                slot.lifecycle.state = AcpConnectionState::Starting;
                registry.bump();
                changed = true;
            }
            let (publish, ready) = watch::channel(None);
            let connection = Arc::new(AccountConnection {
                account_id: definition.id.clone(),
                revision: entry.connection_revision,
                cancel: CancellationToken::new(),
                cleanup: pl_acp::auth::CleanupBudget::new(PROCESS_CLEANUP_LIMIT),
                ready,
                protocol: StateCell::new(None),
                members: StateCell::new(MemberRegistry::default()),
                mcp_source: inner.mcp_source.clone(),
                frontend: AsyncStateCell::new(Frontend::default()),
                join: AcpTaskSlot::default(),
                settled: AtomicBool::new(false),
                supervisor_finished: AtomicBool::new(false),
                failure: StateCell::new(None),
                initialized_at: StateCell::new(None),
                installed_version: StateCell::new(None),
                pending_upgrade_version: StateCell::new(None),
                launch_now: tokio::sync::Notify::new(),
                retirement_wake: inner.retirement_wake.clone(),
                issue: StateCell::new(None),
                retry: tokio::sync::Notify::new(),
                member_close_changed: tokio::sync::Notify::new(),
            });
            registry
                .slots
                .get_mut(&definition.id)
                .expect("validated slot")
                .connection = Some(connection.clone());
            // Registry and join owner are installed before the supervisor can acquire launch resources.
            let run_inner = inner.clone();
            let run_account = connection.clone();
            let run_definition = definition.clone();
            let task = tokio::spawn(async move {
                let result = std::panic::AssertUnwindSafe(supervise(
                    run_inner,
                    run_account.clone(),
                    run_definition,
                    previous,
                    start_at,
                    publish,
                ))
                .catch_unwind()
                .await;
                run_account
                    .supervisor_finished
                    .store(true, Ordering::Release);
                run_account.retirement_wake.notify_one();
                if let Err(panic) = result {
                    std::panic::resume_unwind(panic);
                }
            });
            connection.join.install(task);
            inner.retirement_wake.notify_one();
            Ok((connection, changed))
        })??;
        if changed {
            self.inner.notify();
        }
        Ok(connection)
    }

    pub(super) fn connections(&self) -> Vec<Arc<AccountConnection>> {
        let registry = self.inner.lock();
        registry
            .retiring
            .iter()
            .cloned()
            .chain(
                registry
                    .slots
                    .values()
                    .filter_map(|slot| slot.connection.clone()),
            )
            .collect()
    }
}

async fn supervise(
    inner: Arc<AcpAccountInner>,
    account: Arc<AccountConnection>,
    definition: AcpServiceDefinition,
    previous: Vec<Arc<AccountConnection>>,
    start_at: Option<tokio::time::Instant>,
    publish: watch::Sender<Option<Result<PreparedConnection, AcpFailure>>>,
) {
    for predecessor in previous {
        // A failed observation is retained on the predecessor. Only actual supervisor completion
        // allows launch of this generation; no timeout/restart can overlap two real processes.
        let _ = predecessor.wait().await;
        if !predecessor.settled.load(Ordering::Acquire) {
            publish.send_replace(Some(Err(closed_failure())));
            return;
        }
    }
    if let Some(start_at) = start_at {
        tokio::select! {
            biased;
            () = account.cancel.cancelled() => {},
            () = account.launch_now.notified() => {},
            () = tokio::time::sleep_until(start_at) => {},
        }
    }
    if account.cancel.is_cancelled() {
        publish.send_replace(Some(Err(closed_failure())));
        account.settled.store(true, Ordering::Release);
        return;
    }
    inner.connection_state(&account, AcpConnectionState::Starting);
    let launched = spawn_process(&inner, &account.account_id, &definition, &account.cancel).await;
    let SpawnedConnection {
        mut worker,
        probe_dir,
        expected_version,
        installation_id,
        throughput_source,
        usage_command,
    } = match launched {
        Ok(launch) => launch,
        Err(error) => {
            *account.failure.lock() = Some(error.clone());
            publish.send_replace(Some(Err(error)));
            account.cancel.cancel();
            account.settled.store(true, Ordering::Release);
            return;
        }
    };
    *account.installed_version.lock() = expected_version.clone();
    let streams = worker.take_streams();
    if let Some((writer, reader)) = streams {
        let (protocol, driver) =
            pl_acp::connection::channel(expected_version.clone(), account.cleanup.clone());
        *account.protocol.lock() = Some(protocol.clone());
        if account.cancel.is_cancelled() {
            protocol.cancel();
        }
        let mut sdk = tokio::spawn(driver.run(writer, reader));
        // Deliver host launch first. Business observers must be handed out before a slow
        // initialize, while auth waiters share the validated initialized() result above.
        publish.send_replace(Some(Ok(PreparedConnection {
            protocol: protocol.clone(),
            probe_dir,
            expected_version,
            installation_id,
            throughput_source,
            usage_command,
        })));
        let mut initialized = false;
        let sdk_result = loop {
            tokio::select! {
                biased;
                () = account.cancel.cancelled() => {
                    inner.connection_state(&account, AcpConnectionState::Stopping);
                    account.close_members();
                    break sdk.await;
                }
                result = protocol.initialized(), if !initialized => {
                    initialized = true;
                    match result {
                        Ok(_) => {
                            *account.initialized_at.lock() = Some(tokio::time::Instant::now());
                            inner.connection_state(&account, AcpConnectionState::Ready);
                        }
                        Err(error) => {
                            *account.failure.lock() = Some(super::mapping::map_auth_error(&pl_acp::auth::AuthError::from_connection(error)));
                        }
                    }
                }
                result = &mut sdk => {
                    inner.connection_state(&account, AcpConnectionState::Stopping);
                    break result;
                }
                _exited = worker.observe_exit() => {
                    // Root exit is observable even when descendants keep stdio open. Reclaim
                    // below remains the authority for process wait / cleanup errors.
                    inner.connection_state(&account, AcpConnectionState::Stopping);
                    account.close_members();
                    break sdk.await;
                }
            }
        };
        match sdk_result {
            Ok(exit) => {
                if !exit.sdk_finished || exit.cleanup_timed_out {
                    tracing::warn!(
                        owner = "acpAccountConnection",
                        connection_revision = account.revision,
                        initialization_observed = initialized,
                        cleanup_timed_out = exit.cleanup_timed_out,
                        "ACP SDK did not confirm transport cleanup"
                    );
                    *account.issue.lock() =
                        Some("ACP SDK did not confirm transport cleanup".into());
                } else if let Err(error) = exit.result {
                    account.failure.lock().get_or_insert_with(|| {
                        super::mapping::map_auth_error(&pl_acp::auth::AuthError::from_connection(
                            error,
                        ))
                    });
                }
            }
            Err(error) => {
                tracing::warn!(
                    owner = "acpAccountConnection",
                    connection_revision = account.revision,
                    panicked = error.is_panic(),
                    "ACP SDK task join failed"
                );
                *account.issue.lock() = Some("ACP SDK task join failed".into());
            }
        }
    } else {
        publish.send_replace(Some(Err(closed_failure())));
    }
    // Local cleanup and account process reclaim have independent owners.
    account.close_members();
    loop {
        match worker.reclaim().await {
            Reclaim::Stopped => break,
            Reclaim::Settled(issue) => {
                *account.issue.lock() = Some(issue);
                break;
            }
            Reclaim::Pending(issue) => {
                tracing::warn!(
                    owner = "acpAccountConnection",
                    connection_revision = account.revision,
                    "ACP worker remains pending during process and pipe cleanup"
                );
                *account.issue.lock() = Some(issue);
                inner.connection_state(
                    &account,
                    AcpConnectionState::Blocked {
                        failure: AcpFailure {
                            code: AcpAuthFailureCode::Cleanup,
                            stage: AcpAuthStage::Cleanup,
                            retryable: true,
                        }
                        .failure(),
                    },
                );
                account.retry.notified().await;
            }
        }
    }
    let mut retry_failed = false;
    loop {
        let (members, abandoned_unsettled) = {
            let mut registry = account.members.lock();
            registry.closing = true;
            registry.prune_without_upgrade();
            let mut live = Vec::with_capacity(registry.leases.len());
            let mut abandoned = registry.abandoned_unsettled;
            for record in &registry.leases {
                if let Some(member) = record.member.upgrade() {
                    live.push(member);
                } else {
                    abandoned = true;
                }
            }
            if abandoned {
                registry.abandoned_unsettled = true;
            }
            (live, abandoned)
        };
        let results = futures::future::join_all(members.iter().map(|member| async {
            if retry_failed {
                member.close().await
            } else {
                member.observe_started_close().await
            }
        }))
        .await;
        // Drop upgraded strong references strictly outside `account.members.lock()`.
        drop(members);
        if results.iter().all(|outcome| outcome.local_complete()) {
            if abandoned_unsettled {
                account.issue.lock().get_or_insert_with(|| {
                    "ACP member dropped with unsettled cleanup obligations".into()
                });
            }
            break;
        }
        let retryable = results
            .iter()
            .filter_map(|outcome| outcome.require_complete().err())
            .any(|failure| {
                failure
                    .acp_close_error()
                    .is_some_and(|error| error.retryable)
            });
        inner.connection_state(
            &account,
            AcpConnectionState::Blocked {
                failure: AcpFailure {
                    code: AcpAuthFailureCode::Cleanup,
                    stage: AcpAuthStage::Cleanup,
                    retryable,
                }
                .failure(),
            },
        );
        retry_failed = tokio::select! {
            biased;
            () = account.member_close_changed.notified() => false,
            () = account.retry.notified() => true,
        };
    }
    {
        let mut registry = account.members.lock();
        registry.leases.clear();
    }
    account.close_frontend().await;
    account.settled.store(true, Ordering::Release);
}

struct SpawnedConnection {
    worker: AcpWorker,
    probe_dir: PathBuf,
    expected_version: Option<String>,
    installation_id: Option<String>,
    throughput_source: Option<AcpThroughputSource>,
    usage_command: Option<Arc<AcpSpawnRequest>>,
}

/// 准备探测目录并启动已验证的官方程序；失败时映射为类型化阶段错误。
async fn spawn_process(
    inner: &Arc<AcpAccountInner>,
    account_id: &str,
    definition: &AcpServiceDefinition,
    cancellation: &CancellationToken,
) -> Result<SpawnedConnection, AcpFailure> {
    let probe_dir = prepare_probe_dir(inner, account_id)
        .await
        .map_err(|_error| AcpFailure {
            code: AcpAuthFailureCode::Io,
            stage: AcpAuthStage::Config,
            retryable: true,
        })?;
    let resolved = super::super::acp_launch::resolve_launch(
        &inner.paths,
        definition,
        &probe_dir,
        cancellation,
    )
    .await
    .map_err(|error| {
        use super::super::acp_launch::AcpLaunchError;
        match error {
            AcpLaunchError::Template(error) => prepare_failure(error),
            AcpLaunchError::Cancelled => AcpFailure {
                code: AcpAuthFailureCode::Cancelled,
                stage: AcpAuthStage::Config,
                retryable: false,
            },
            AcpLaunchError::MissingExecutable => AcpFailure {
                code: AcpAuthFailureCode::MissingExecutable,
                stage: AcpAuthStage::Process,
                retryable: false,
            },
            AcpLaunchError::InvalidWorkingDirectory | AcpLaunchError::InvalidDefinition => {
                AcpFailure {
                    code: AcpAuthFailureCode::Io,
                    stage: AcpAuthStage::Config,
                    retryable: false,
                }
            }
        }
    })?;
    tracing::debug!(
        managed_template = resolved.template.is_some(),
        "ACP launch prepared"
    );
    let throughput_source = resolved.throughput_source();
    let usage_command = super::strategy::agy_cli::is_launch(&resolved.program, &resolved.args)
        .then(|| {
            Arc::new(AcpSpawnRequest {
                program: resolved.program.clone(),
                args: vec!["usage".into(), "--json".into()],
                env: resolved.env.clone(),
                cwd: probe_dir.clone(),
            })
        });
    let request = AcpSpawnRequest {
        program: resolved.program,
        args: resolved.args,
        env: resolved.env,
        cwd: probe_dir.clone(),
    };
    match AcpWorker::spawn(request, &inner.workers, cancellation).await {
        Ok(worker) => Ok(SpawnedConnection {
            worker,
            probe_dir,
            expected_version: resolved.expected_server_version,
            installation_id: resolved.installation_id,
            throughput_source,
            usage_command,
        }),
        Err(error) => Err(spawn_failure(error)),
    }
}

/// 启动错误到类型化阶段错误的穷尽映射。
fn spawn_failure(error: AcpSpawnError) -> AcpFailure {
    match error {
        AcpSpawnError::MissingExecutable => AcpFailure {
            code: AcpAuthFailureCode::MissingExecutable,
            stage: AcpAuthStage::Process,
            retryable: false,
        },
        AcpSpawnError::Startup { source } => {
            // 原始原因只作内部诊断：日志只记录安全步骤与有界长度，绝不记录或透出任意文本。
            tracing::warn!(
                step = "process",
                source_bytes = source.len(),
                "ACP 连接启动失败"
            );
            AcpFailure {
                code: AcpAuthFailureCode::Startup,
                stage: AcpAuthStage::Process,
                retryable: true,
            }
        }
        AcpSpawnError::Cancelled => AcpFailure {
            code: AcpAuthFailureCode::Cancelled,
            stage: AcpAuthStage::Process,
            retryable: true,
        },
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(test)]
mod lease_tests {
    use super::*;

    fn test_connection() -> Arc<AccountConnection> {
        let (_tx, ready) = watch::channel(None);
        Arc::new(AccountConnection {
            account_id: "test-account".into(),
            revision: 1,
            cancel: CancellationToken::new(),
            cleanup: pl_acp::auth::CleanupBudget::new(PROCESS_CLEANUP_LIMIT),
            ready,
            protocol: StateCell::new(None),
            members: StateCell::new(MemberRegistry::default()),
            mcp_source: crate::HostMcpSource::Bundled(PathBuf::from("nonexistent")),
            frontend: AsyncStateCell::new(Frontend::default()),
            join: AcpTaskSlot::default(),
            settled: AtomicBool::new(false),
            supervisor_finished: AtomicBool::new(false),
            failure: StateCell::new(None),
            initialized_at: StateCell::new(None),
            installed_version: StateCell::new(None),
            pending_upgrade_version: StateCell::new(None),
            launch_now: tokio::sync::Notify::new(),
            retirement_wake: Arc::new(tokio::sync::Notify::new()),
            issue: StateCell::new(None),
            retry: tokio::sync::Notify::new(),
            member_close_changed: tokio::sync::Notify::new(),
        })
    }

    fn attach_dummy(connection: &Arc<AccountConnection>) -> Result<AccountConnectionLease> {
        let mut registry = connection.members.lock();
        ensure!(
            !registry.closing && !connection.cancel.is_cancelled(),
            "ACP account connection is closing"
        );
        registry.prune_without_upgrade();
        let lease_id = registry.next_lease_id;
        registry.next_lease_id = registry.next_lease_id.wrapping_add(1);
        let state = Arc::new(AtomicU8::new(LEASE_ACTIVE));
        registry.leases.push(MemberLeaseRecord {
            lease_id,
            member: Weak::new(),
            state: Arc::clone(&state),
        });
        Ok(AccountConnectionLease {
            account: Arc::clone(connection),
            lease_id,
            state,
        })
    }

    #[test]
    fn lease_drop_does_not_reenter_members_lock_and_tracks_abandoned_obligations() {
        let connection = test_connection();
        let lease = attach_dummy(&connection).expect("attach");
        assert!(connection.mark_pending_upgrade_if_active("2.0.0"));

        // Hold `members.lock()` on the same thread while dropping an unsettled lease:
        // must not self-deadlock, and must mark `abandoned_unsettled` on subsequent prune.
        {
            let _guard = connection.members.lock();
            drop(lease);
        }
        assert!(!connection.mark_pending_upgrade_if_active("2.0.1"));
        assert!(connection.members.lock().abandoned_unsettled);
    }

    #[test]
    fn lease_settle_triggers_pending_upgrade_cancel_and_rejects_post_close_attach() {
        let connection = test_connection();
        let lease = attach_dummy(&connection).expect("attach");
        let lease_id = lease.lease_id;
        assert!(connection.mark_pending_upgrade_if_active("2.0.0"));
        assert!(!connection.cancel.is_cancelled());

        lease.settle();
        // Repeat settle is idempotent and does not panic or set abandoned_unsettled.
        connection.settle_member_lease(lease_id);
        assert!(connection.cancel.is_cancelled());
        assert!(!connection.members.lock().abandoned_unsettled);

        // Once closing, new attach must be rejected atomically under the same lock.
        assert!(attach_dummy(&connection).is_err());
    }
}
