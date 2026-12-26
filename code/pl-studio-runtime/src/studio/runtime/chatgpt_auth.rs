//! Canonical login owner; unsuccessful or discarded attempts never become saved accounts.
#[cfg(test)]
use super::StudioRuntime;
use crate::protocol::*;
use anyhow::{Context, Result};
use base64::Engine;
use pl_lifecycle::TaskCompletion;
use pl_model::config::{AccountConfig, AccountId};
use pl_model_auth::chatgpt::{
    ChatGptAuthError, ChatGptAuthorization, ChatGptCredentialRecord, ChatGptCredentialState,
    ChatGptRegistrationHint, ChatGptSignOut,
};
use std::sync::Arc;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[cfg(not(test))]
mod browser;

use super::task_registry::{RetainedTaskRegistry, business_task_result};
use crate::studio::runtime::state_cell::StateCell;

#[derive(Clone)]
pub(crate) struct ChatGptAuthRuntime {
    inner: Arc<StateCell<LoginRegistry>>,
    sign_outs: Arc<StateCell<SignOutRegistry>>,
    updates: watch::Sender<u64>,
    #[cfg(test)]
    opened_url: Arc<StateCell<Option<String>>>,
}

type LoginRegistry = RetainedTaskRegistry<String, Operation, ()>;
type SignOutRegistry = RetainedTaskRegistry<AccountId, String, Result<ChatGptSignOutResult>>;

fn retain_login(
    registry: &mut LoginRegistry,
    generation: u64,
    id: String,
    operation: Operation,
    task: tokio::task::JoinHandle<()>,
) -> Arc<TaskCompletion<()>> {
    let cancel = operation.cancellation.clone();
    registry.retain(generation, id, operation, cancel, task)
}

struct Operation {
    account_revision: Option<u64>,
    snapshot: ChatGptLoginSnapshot,
    record: Option<ChatGptCredentialRecord>,
    claimed: bool,
    pending_generation: Option<String>,
    cancellation: CancellationToken,
    done: watch::Receiver<bool>,
}

pub(super) struct LoginClaim {
    pub(super) record: ChatGptCredentialRecord,
    pub(super) account_revision: Option<u64>,
}

impl ChatGptAuthRuntime {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(StateCell::new(LoginRegistry::default())),
            sign_outs: Arc::new(StateCell::new(SignOutRegistry::default())),
            updates: watch::channel(0u64).0,
            #[cfg(test)]
            opened_url: Arc::new(StateCell::new(None)),
        }
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.updates.subscribe()
    }

    pub(crate) fn read(&self, login_id: &str) -> Result<ChatGptLoginSnapshot> {
        let registry = self.inner.lock();
        registry
            .get(login_id)
            .map(|operation| operation.snapshot.clone())
            .ok_or_else(|| StudioError::invalid_argument("Unknown ChatGPT login").into())
    }

    /// The mutex spans the synchronous CAS/credential transaction, so cancel cannot race a
    /// successful save. A failed transaction leaves the original result eligible for explicit retry.
    pub(crate) fn with_claim<T>(
        &self,
        intent: &AccountAuthenticationIntent,
        account_id: &str,
        config: &crate::config::ConfigRuntime,
        save: impl FnOnce(Option<LoginClaim>) -> Result<T>,
    ) -> Result<T> {
        let mut registry = self.inner.lock();
        if self.signing_out(&AccountId::new(account_id)?) {
            return Err(StudioError::invalid_argument("ChatGPT sign-out is in progress").into());
        }
        let selected = match intent {
            AccountAuthenticationIntent::ChatGpt {
                login_id,
                editor_id,
            } => {
                let operation = registry
                    .get_mut(login_id)
                    .ok_or_else(|| StudioError::invalid_argument("Unknown ChatGPT login"))?;
                if operation.snapshot.editor_id != *editor_id
                    || operation.snapshot.account_id != account_id
                    || operation.snapshot.phase != ChatGptLoginPhase::Succeeded
                    || operation.claimed
                    || operation.cancellation.is_cancelled()
                    || operation
                        .snapshot
                        .expires_at
                        .is_some_and(|expiry| expiry <= crate::studio::unix_seconds())
                {
                    return Err(StudioError::invalid_argument(
                        "ChatGPT login is not eligible for this save",
                    )
                    .into());
                }
                Some(LoginClaim {
                    record: operation.record.clone().ok_or_else(|| {
                        StudioError::invalid_argument("ChatGPT login has no credentials")
                    })?,
                    account_revision: operation.account_revision,
                })
            }
            _ => None,
        };
        let result = save(selected)?;
        if let AccountAuthenticationIntent::ChatGpt { login_id, .. } = intent {
            let operation = registry
                .get_mut(login_id)
                .expect("claim lock retains operation");
            operation.claimed = true;
            operation.record = None;
            if let Some(generation) = operation.pending_generation.take()
                && config
                    .discard_chatgpt_pending_registration(account_id, &generation)
                    .is_err()
            {
                // Do not turn a committed credential transaction into a failed save.
                tracing::warn!("Could not remove the committed ChatGPT pending registration");
            }
            if operation.snapshot.pending_issued_client_id.take().is_some() {
                operation.snapshot.revision += 1;
                self.updates
                    .send_modify(|revision| *revision = revision.saturating_add(1));
            }
        } else if matches!(intent, AccountAuthenticationIntent::ApiKey) {
            for operation in registry
                .values_mut()
                .filter(|operation| operation.snapshot.account_id == account_id)
            {
                operation.cancellation.cancel();
                operation.record = None;
                operation.claimed = true;
            }
            // No login can recreate the discarded slot until this cleanup releases admission.
            if discard_pending(config, account_id).is_err() {
                tracing::warn!(
                    "Could not discard a pending ChatGPT registration after removing its intent"
                );
            }
        }
        Ok(result)
    }

    fn cancel_and_snapshot(&self) -> Vec<Arc<TaskCompletion<()>>> {
        let mut registry = self.inner.lock();
        let tasks = registry.begin_close();
        for operation in registry.values_mut() {
            operation.record = None;
        }
        tasks
    }

    pub(crate) fn signal_cancel(&self) {
        self.cancel_and_snapshot();
    }

    pub(crate) async fn close(&self) -> Result<()> {
        let tasks = self.sign_outs.lock().begin_close();
        let mut result = Self::join_operations(self.cancel_and_snapshot()).await;
        for task in tasks {
            if let Err(error) = task.join().await {
                result = result.and(Err(error.into()));
            }
        }
        result
    }

    fn signing_out(&self, account: &AccountId) -> bool {
        self.sign_outs
            .lock()
            .get(account)
            .is_some_and(|op| !op.task.is_finished())
    }

    pub(super) async fn discard_account(&self, account_id: &str) -> Result<()> {
        let tasks = {
            let mut registry = self.inner.lock();
            let ids = registry.keys().cloned().collect::<Vec<_>>();
            ids.iter()
                .filter_map(|id| {
                    let operation = registry.get_mut(id)?;
                    if operation.snapshot.account_id != account_id {
                        return None;
                    }
                    operation.cancellation.cancel();
                    operation.record = None;
                    operation.claimed = true;
                    Some(Arc::clone(&operation.task))
                })
                .collect()
        };
        Self::join_operations(tasks).await
    }

    async fn join_operations(tasks: Vec<Arc<TaskCompletion<()>>>) -> Result<()> {
        let mut failure = None;
        for task in tasks {
            if let Err(error) = Self::join_task(&task).await {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    async fn join(&self, id: &str) -> Result<()> {
        let task = self
            .inner
            .lock()
            .get(id)
            .map(|operation| Arc::clone(&operation.task))
            .ok_or_else(|| StudioError::invalid_argument("Unknown ChatGPT login"))?;
        Self::join_task(&task).await
    }

    async fn join_task(task: &TaskCompletion<()>) -> Result<()> {
        // done is an admission fact, not the worker's join result.
        task.join()
            .await
            .context(StudioError::invalid_argument("ChatGPT login worker failed"))?;
        Ok(())
    }

    fn publish(&self, id: &str, phase: ChatGptLoginPhase) {
        let mut registry = self.inner.lock();
        if let Some(operation) = registry.get_mut(id)
            && !operation.cancellation.is_cancelled()
        {
            operation.snapshot.revision += 1;
            operation.snapshot.phase = phase;
            self.updates
                .send_modify(|revision| *revision = revision.saturating_add(1));
        }
    }

    fn persist_pending(
        &self,
        id: &str,
        config: &crate::config::ConfigRuntime,
        record: ChatGptCredentialRecord,
    ) -> std::result::Result<(), ChatGptAuthError> {
        // This callback is synchronous by contract. Keep the admission lock across the
        // short protected transaction so cancellation and a late callback have one order.
        let mut registry = self.inner.lock();
        let operation = registry.get_mut(id).ok_or(ChatGptAuthError::Revoked)?;
        if operation.cancellation.is_cancelled() {
            return Err(ChatGptAuthError::Revoked);
        }
        let account_id = &operation.snapshot.account_id;
        let revision = config
            .account_configuration_revision(&AccountIdentity::Native {
                account_id: account_id.clone(),
            })
            .map_err(|_| ChatGptAuthError::Storage)?;
        if revision != operation.account_revision {
            return Err(ChatGptAuthError::Revoked);
        }
        config
            .save_chatgpt_pending_registration(account_id, &record)
            .map_err(|_| ChatGptAuthError::Storage)?;
        operation.pending_generation = Some(record.credential_generation);
        operation.snapshot.pending_issued_client_id = Some(record.issued_client_id);
        Ok(())
    }

    async fn worker(
        &self,
        id: String,
        config: crate::config::ConfigRuntime,
        input: LoginInput,
        cancel: CancellationToken,
    ) {
        let result: Option<std::result::Result<_, LoginFailure>> = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            result = async {
                let LoginInput { host_id, verified, pending } = input;
                let previous = verified.clone().or_else(|| pending.as_ref().map(|record| ChatGptRegistrationHint {
                    issued_client_id: record.issued_client_id.clone(),
                    account: None,
                    id_token_hint: None,
                    request_plan_consent: false,
                }));
                let authorization = ChatGptAuthorization::prepare(host_id.clone(), previous).await?;
                #[cfg(not(test))]
                browser::open(authorization.authorization_url())
                    .await
                    .map_err(|_| LoginFailure(ChatGptLoginFailure { code: ChatGptLoginFailureCode::BrowserUnavailable, retryable: true }))?;
                #[cfg(test)]
                {
                    *self.opened_url.lock() = Some(authorization.authorization_url().to_owned());
                }
                self.publish(&id, ChatGptLoginPhase::AwaitingBrowser);
                // The listener and exchange stay owned by this future and are dropped
                // before cancellation is published.
                Ok(authorization.finish_with_progress(
                    |issued| {
                        if verified.is_some() {
                            // The verified registration is already durable, even if its
                            // protected token record is absent.
                            return Ok(());
                        }
                        let record = match pending {
                            Some(record) if record.issued_client_id == issued => record,
                            Some(_) => return Err(ChatGptAuthError::InvalidCallback),
                            None => ChatGptCredentialRecord::pending(issued.into(), host_id)?,
                        };
                        self.persist_pending(&id, &config, record)
                    },
                    || self.publish(&id, ChatGptLoginPhase::ExchangingCode),
                ).await?)
            } => Some(result),
        };
        let mut registry = self.inner.lock();
        if let Some(operation) = registry.get_mut(&id) {
            operation.snapshot.revision += 1;
            let result = if operation.cancellation.is_cancelled() {
                None
            } else {
                result
            };
            match result {
                None => {
                    operation.snapshot.phase = ChatGptLoginPhase::Cancelled;
                    operation.record = None;
                }
                Some(Ok(record)) => {
                    operation.snapshot.phase = ChatGptLoginPhase::Succeeded;
                    operation.snapshot.account = record.account.clone();
                    operation.snapshot.expires_at = record.expires_at;
                    operation.record = Some(record);
                }
                Some(Err(failure)) => {
                    operation.snapshot.phase = ChatGptLoginPhase::Failed;
                    operation.snapshot.failure = Some(failure.0);
                }
            }
            self.updates
                .send_modify(|revision| *revision = revision.saturating_add(1));
        }
    }
}

struct LoginFailure(ChatGptLoginFailure);

impl From<ChatGptAuthError> for LoginFailure {
    fn from(error: ChatGptAuthError) -> Self {
        use ChatGptAuthError as Error;
        use ChatGptLoginFailureCode as Code;
        let (code, retryable) = match error {
            Error::Network | Error::RequestNotSent => (Code::Network, true),
            Error::InvalidClient => (Code::InvalidClient, false),
            Error::AuthorizationDenied => (Code::AuthorizationDenied, false),
            Error::InvalidCallback => (Code::InvalidCallback, false),
            Error::InvalidIdentity
            | Error::Revoked
            | Error::UnsupportedResource
            | Error::MissingPlanPermission => (Code::InvalidIdentity, false),
            Error::Expired | Error::ReauthorizationRequired => (Code::Expired, true),
            Error::Storage | Error::RecoveryRequired => (Code::Storage, true),
        };
        Self(ChatGptLoginFailure { code, retryable })
    }
}

fn discard_pending(config: &crate::config::ConfigRuntime, account_id: &str) -> Result<()> {
    if let Some(pending) = config.load_chatgpt_pending_registration(account_id)? {
        config.discard_chatgpt_pending_registration(account_id, &pending.credential_generation)?;
    }
    Ok(())
}

fn usable_id_token_hint(record: &ChatGptCredentialRecord) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Expiration {
        exp: i64,
    }

    // The record was already signature-verified at issuance. Use the standard ID
    // token expiry solely to omit an unusable hint, never to establish identity.
    let token = record.id_token.as_ref()?;
    let (_, payload_and_signature) = token.split_once('.')?;
    let (payload, _) = payload_and_signature.split_once('.')?;
    let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let expires = serde_json::from_slice::<Expiration>(&json).ok()?;
    (expires.exp > crate::studio::unix_seconds()).then(|| token.clone())
}

struct LoginInput {
    host_id: String,
    verified: Option<ChatGptRegistrationHint>,
    pending: Option<ChatGptCredentialRecord>,
}

fn verified_registration_hint(
    saved: Option<&AccountConfig>,
    request_plan_consent: bool,
) -> Option<ChatGptRegistrationHint> {
    let account = saved.filter(|account| {
        account.uses_chatgpt_subscription() && !account.chatgpt_needs_migration
    })?;
    let active = account.chatgpt_credentials.as_ref();
    let identity = active
        .and_then(|record| record.account.as_ref())
        .or(account.chatgpt_account.as_ref())?;
    Some(ChatGptRegistrationHint {
        issued_client_id: identity.issued_client_id.clone(),
        account: Some(identity.clone()),
        id_token_hint: active.and_then(usable_id_token_hint),
        request_plan_consent: request_plan_consent && !identity.plan_usage_enabled(),
    })
}

pub(super) fn connection_state(account: &AccountConfig) -> Option<ChatGptConnectionState> {
    use ChatGptConnectionState as Connection;
    use ChatGptCredentialState as State;
    if !account.uses_chatgpt_subscription() {
        return None;
    }
    if account.chatgpt_needs_migration {
        return Some(Connection::NeedsMigration);
    }
    Some(match account.chatgpt_credentials.as_ref() {
        Some(record) => match record.state {
            State::PendingVerification => Connection::PendingVerification,
            State::SignedOut | State::SigningOut | State::SignedOutRemoteConfirmed => {
                Connection::SignedOut
            }
            State::ReauthorizationRequired => Connection::ReauthorizationRequired,
            State::Connected
                if record.refresh_in_flight
                    || (record.refresh_token.is_none()
                        && record
                            .expires_at
                            .is_none_or(|expiry| expiry <= crate::studio::unix_seconds())) =>
            {
                Connection::ReauthorizationRequired
            }
            State::Connected
                if record
                    .account
                    .as_ref()
                    .is_some_and(|account| account.plan_usage_enabled()) =>
            {
                Connection::ConnectedWithSubscription
            }
            State::Connected => Connection::ConnectedWithoutSubscription,
        },
        None if account.chatgpt_account.is_some() => Connection::ReauthorizationRequired,
        None => Connection::Unregistered,
    })
}

pub(super) fn account_info(
    account: &AccountConfig,
) -> Option<pl_model_auth::chatgpt::ChatGptAccountInfo> {
    account.uses_chatgpt_subscription().then_some(())?;
    if account.chatgpt_needs_migration {
        return None;
    }
    account
        .chatgpt_credentials
        .as_ref()
        .and_then(|record| record.account.clone())
}

impl super::StudioAccountsHandle<'_> {
    /// Abandon an unverified registration without altering a saved account.
    pub async fn discard_chatgpt_pending_registration(self, account_id: String) -> Result<()> {
        let id = AccountId::new(&account_id)?;
        let accounts = self.runtime.accounts.clone();
        tokio::task::spawn_blocking(move || {
            let registry = accounts.chatgpt_auth.inner.lock();
            if registry.values().any(|operation| {
                operation.snapshot.account_id == id.as_str()
                    && (!*operation.done.borrow()
                        || (!operation.claimed && operation.record.is_some()))
            }) {
                return Err(StudioError::invalid_argument(
                    "Cancel this account's login before discarding its pending registration",
                )
                .into());
            }
            discard_pending(&accounts.config_runtime, id.as_str())
        })
        .await?
    }

    /// Close admission, settle account-bound work, then durably sign out.
    pub async fn sign_out_chatgpt(self, account_id: String) -> Result<ChatGptSignOutResult> {
        let id = AccountId::new(&account_id)?;
        let runtime = self.runtime.clone();
        let owner = &runtime.accounts.chatgpt_auth;
        let task = {
            // Same lock order as save and start; no login result can commit after
            // this credential owner is selected for sign-out.
            let logins = owner.inner.lock();
            let mut sign_outs = owner.sign_outs.lock();
            if logins.is_closing() || sign_outs.is_closing() {
                return Err(
                    StudioError::invalid_argument("ChatGPT sign-out admission is closed").into(),
                );
            }
            let snapshot = runtime.config_runtime.read()?;
            let account = snapshot
                .canonical_config()
                .models
                .accounts
                .get(&id)
                .filter(|account| {
                    account.uses_chatgpt_subscription() && !account.chatgpt_needs_migration
                })
                .ok_or_else(|| StudioError::invalid_argument("No saved ChatGPT registration"))?;
            let record = account
                .chatgpt_credentials
                .as_ref()
                .ok_or_else(|| StudioError::invalid_argument("No saved ChatGPT registration"))?;
            let generation = &record.credential_generation;
            if let Some(existing) = sign_outs.get(&id)
                && existing.payload == *generation
                && (!existing.task.is_finished()
                    || matches!(existing.task.try_join(), Some(Ok(value)) if value.is_ok()))
            {
                Arc::clone(&existing.task)
            } else if let Some(result) = record.state.sign_out_result() {
                // A durable terminal state is the only evidence of a completed sign-out;
                // report what was recorded instead of revoking the registration again.
                return Ok(sign_out_result(result));
            } else {
                let session = account.chatgpt_session.clone().ok_or_else(|| {
                    StudioError::invalid_argument("No live ChatGPT credential owner")
                })?;
                for finished in sign_outs.finished_ids() {
                    sign_outs.remove(finished);
                }
                let key = sign_outs
                    .allocate_id()
                    .context("ChatGPT sign-out identity exhausted")?;
                // Fences new credential resolutions and late refresh publication
                // before looking at the account's existing executions.
                session.revoke_local();
                let worker = runtime.clone();
                let worker_id = id.clone();
                let handle = tokio::spawn(async move {
                    worker
                        .accounts
                        .chatgpt_auth
                        .discard_account(worker_id.as_str())
                        .await?;
                    worker.catalog.models.cancel_account(&worker_id).await?;
                    settle_account_turns(&worker, &worker_id).await?;
                    let outcome = session.sign_out().await?;
                    let config = worker.config_runtime.clone();
                    let generation = session.registration_id().to_owned();
                    tokio::task::spawn_blocking(move || {
                        publish_sign_out(&config, &worker_id, &generation, outcome)
                    })
                    .await??;
                    Ok(sign_out_result(outcome))
                });
                sign_outs.retain(
                    key,
                    id.clone(),
                    generation.clone(),
                    CancellationToken::new(),
                    handle,
                )
            }
        };
        business_task_result(task.join().await)
    }

    pub async fn start_chatgpt_login(
        self,
        input: StartChatGptLoginRequest,
    ) -> Result<ChatGptLoginCommandReply> {
        self.runtime.accounts.start_chatgpt_login(input).await
    }

    pub async fn cancel_chatgpt_login(
        self,
        input: CancelChatGptLoginRequest,
    ) -> Result<ChatGptLoginCommandReply> {
        self.runtime.accounts.cancel_chatgpt_login(input).await
    }
}

fn publish_sign_out(
    config: &crate::config::ConfigRuntime,
    id: &AccountId,
    generation: &str,
    outcome: ChatGptSignOut,
) -> Result<()> {
    config.update_with_effective(None, |desired, _| {
        let mut next = desired.clone();
        let Some(account) = next.models.accounts.get_mut(id) else {
            return Ok(next);
        };
        let Some(record) = account
            .chatgpt_credentials
            .as_mut()
            .filter(|record| record.credential_generation == generation)
        else {
            return Ok(next);
        };
        // sign_out has already persisted and read back this transition. Config keeps
        // the protected payload when its binding/generation is unchanged; only its
        // projection is changed here so unrelated credential owners remain in place.
        record.state = ChatGptCredentialState::signed_out(outcome);
        record.access_token = None;
        record.refresh_token = None;
        record.id_token = None;
        record.expires_at = None;
        record.earliest_refresh_at = None;
        record.refresh_in_flight = false;
        account.chatgpt_session = None;
        Ok(next)
    })?;
    Ok(())
}

fn sign_out_result(value: ChatGptSignOut) -> ChatGptSignOutResult {
    match value {
        ChatGptSignOut::RemoteConfirmed => ChatGptSignOutResult::RemoteConfirmed,
        ChatGptSignOut::LocalOnly => ChatGptSignOutResult::LocalOnly,
    }
}

async fn settle_account_turns(runtime: &super::StudioRuntime, id: &AccountId) -> Result<()> {
    use any_agent::thread::ThreadError;
    let threads = runtime.session_commands.domain.table().observed_threads();
    let mut selected = Vec::new();
    for (_, thread) in threads {
        let snapshot = thread.snapshot_shared();
        if let Some(execution) = &snapshot.execution
            && crate::studio::model_route::projected(&snapshot)?
                .is_some_and(|route| route.account_id == id.as_str())
        {
            selected.push((thread, execution.id.clone()));
        }
    }
    let settle =
        futures::future::try_join_all(selected.into_iter().map(|(thread, execution)| async move {
            let mut view = thread.subscribe();
            match thread.interrupt_execution(execution.clone()).await {
                Ok(_) | Err(ThreadError::InvalidIdentity | ThreadError::Closed) => {}
                Err(error) => return Err(error),
            }
            while let Some(snapshot) = view.next_shared().await {
                if snapshot
                    .execution
                    .as_ref()
                    .is_none_or(|active| active.id != execution)
                {
                    break;
                }
            }
            Ok(())
        }));
    tokio::time::timeout(super::ARCHIVE_TREE_SETTLE_TIMEOUT, settle)
        .await
        .context("ChatGPT account executions did not settle")??;
    Ok(())
}

impl crate::studio::runtime::AccountServices {
    async fn start_chatgpt_login(
        &self,
        input: StartChatGptLoginRequest,
    ) -> Result<ChatGptLoginCommandReply> {
        for id in [&input.login_id, &input.editor_id, &input.account_id] {
            pl_studio_session::command_receipts::validate_operation_id(id)?;
        }
        let identity = AccountIdentity::Native {
            account_id: input.account_id.clone(),
        };
        let account_revision = self
            .config_runtime
            .account_configuration_revision(&identity)?;
        let current = self.config_runtime.read()?;
        if self
            .config_runtime
            .account_configuration_revision(&identity)?
            != account_revision
        {
            return Err(StudioError::invalid_argument(
                "Account changed while starting ChatGPT login",
            )
            .into());
        }
        let id = AccountId::new(&input.account_id)?;
        let saved = current.canonical_config().models.accounts.get(&id);
        if saved.is_some_and(|account| account.chatgpt_needs_migration)
            && !input.confirm_legacy_rebind
        {
            return Err(StudioError::invalid_argument(
                "Confirm the ChatGPT workspace rebind before migrating",
            )
            .into());
        }
        let mut verified = verified_registration_hint(saved, input.request_plan_consent);
        if let Some(hint) = verified.as_mut()
            && let Some(generation) = saved
                .and_then(|account| account.chatgpt_credentials.as_ref())
                .map(|record| record.credential_generation.clone())
        {
            // The snapshot may lag another owner's durable transition. Do not open a browser
            // for an unfinished sign-out or a replaced generation, and never reuse an
            // ID-token hint the credential store has already cleared.
            let state = self
                .config_runtime
                .chatgpt_login_state(&input.account_id, &generation)?;
            if state.sign_out_result().is_some() {
                hint.id_token_hint = None;
            }
        }
        let mut registry = self.chatgpt_auth.inner.lock();
        if self.chatgpt_auth.signing_out(&id) {
            return Err(StudioError::invalid_argument("ChatGPT sign-out is in progress").into());
        }
        if let Some(operation) = registry.get(&input.login_id) {
            if operation.snapshot.editor_id != input.editor_id
                || operation.snapshot.account_id != input.account_id
            {
                return Err(StudioError::invalid_argument(
                    "Login ID belongs to another editor/account",
                )
                .into());
            }
            let snapshot = operation.snapshot.clone();
            return Ok(ChatGptLoginCommandReply {
                stamp: self.resource_stamp(
                    format!("chatgpt-login:{}", input.login_id),
                    snapshot.revision,
                ),
                snapshot,
            });
        }
        if registry.is_closing() || registry.len() >= 4096 {
            return Err(StudioError::invalid_argument("ChatGPT login admission is closed").into());
        }
        if registry
            .values()
            .filter(|operation| !*operation.done.borrow())
            .count()
            >= 16
        {
            return Err(StudioError::invalid_argument("Too many active ChatGPT logins").into());
        }
        if registry.values().any(|operation| {
            (operation.snapshot.editor_id == input.editor_id
                || operation.snapshot.account_id == input.account_id)
                && !*operation.done.borrow()
        }) {
            return Err(StudioError::invalid_argument(
                "Editor or account already has an active ChatGPT login",
            )
            .into());
        }
        if self
            .config_runtime
            .account_configuration_revision(&identity)?
            != account_revision
        {
            return Err(StudioError::invalid_argument(
                "Account changed while starting ChatGPT login",
            )
            .into());
        }
        let host_id = self.config_runtime.chatgpt_host_id()?;
        let pending = if verified.is_none() {
            self.config_runtime
                .load_chatgpt_pending_registration(&input.account_id)?
        } else {
            None
        };
        let pending_issued_client_id = pending
            .as_ref()
            .map(|record| record.issued_client_id.clone());
        let login = LoginInput {
            host_id,
            verified,
            pending,
        };
        // A new intent invalidates all unclaimed results of this editor.
        for operation in registry
            .values_mut()
            .filter(|operation| operation.snapshot.editor_id == input.editor_id)
        {
            operation.record = None;
            operation.claimed = true;
        }
        let generation = registry
            .allocate_id()
            .ok_or_else(|| StudioError::invalid_argument("ChatGPT login identity exhausted"))?;
        let cancellation = CancellationToken::new();
        let (done, receiver) = watch::channel(false);
        let snapshot = ChatGptLoginSnapshot {
            login_id: input.login_id.clone(),
            editor_id: input.editor_id,
            account_id: input.account_id,
            revision: 1,
            phase: ChatGptLoginPhase::Preparing,
            pending_issued_client_id,
            expires_at: None,
            account: None,
            failure: None,
        };
        let owner = self.chatgpt_auth.clone();
        let config = self.config_runtime.clone();
        let login_id = input.login_id.clone();
        let cancel = cancellation.clone();
        let task = tokio::spawn(async move {
            use futures::FutureExt;
            if std::panic::AssertUnwindSafe(owner.worker(login_id.clone(), config, login, cancel))
                .catch_unwind()
                .await
                .is_err()
            {
                let mut registry = owner.inner.lock();
                if let Some(operation) = registry.get_mut(&login_id) {
                    operation.snapshot.revision += 1;
                    operation.snapshot.phase = ChatGptLoginPhase::Failed;
                    operation.snapshot.failure = Some(ChatGptLoginFailure {
                        code: ChatGptLoginFailureCode::TaskFailed,
                        retryable: false,
                    });
                    operation.record = None;
                    owner
                        .updates
                        .send_modify(|revision| *revision = revision.saturating_add(1));
                }
            }
            done.send_replace(true);
        });
        retain_login(
            &mut registry,
            generation,
            input.login_id.clone(),
            Operation {
                account_revision,
                snapshot: snapshot.clone(),
                record: None,
                claimed: false,
                pending_generation: None,
                cancellation,
                done: receiver,
            },
            task,
        );
        self.chatgpt_auth
            .updates
            .send_modify(|revision| *revision = revision.saturating_add(1));
        Ok(ChatGptLoginCommandReply {
            stamp: self.resource_stamp(
                format!("chatgpt-login:{}", input.login_id),
                snapshot.revision,
            ),
            snapshot,
        })
    }

    async fn cancel_chatgpt_login(
        &self,
        input: CancelChatGptLoginRequest,
    ) -> Result<ChatGptLoginCommandReply> {
        {
            let mut registry = self.chatgpt_auth.inner.lock();
            let operation = registry
                .get_mut(&input.login_id)
                .ok_or_else(|| StudioError::invalid_argument("Unknown ChatGPT login"))?;
            if operation.snapshot.editor_id != input.editor_id
                || operation.snapshot.account_id != input.account_id
            {
                return Err(StudioError::invalid_argument(
                    "Login ID belongs to another editor/account",
                )
                .into());
            }
            operation.cancellation.cancel();
            operation.record = None;
            operation.claimed = true;
        }
        self.chatgpt_auth.join(&input.login_id).await?;
        let snapshot = {
            let mut registry = self.chatgpt_auth.inner.lock();
            let operation = registry
                .get_mut(&input.login_id)
                .expect("retained operation");
            if operation.snapshot.phase != ChatGptLoginPhase::Cancelled {
                operation.snapshot.revision += 1;
                operation.snapshot.phase = ChatGptLoginPhase::Cancelled;
                operation.snapshot.account = None;
                operation.snapshot.expires_at = None;
                operation.snapshot.failure = None;
            }
            operation.snapshot.clone()
        };
        self.chatgpt_auth
            .updates
            .send_modify(|revision| *revision = revision.saturating_add(1));
        Ok(ChatGptLoginCommandReply {
            stamp: self.resource_stamp(
                format!("chatgpt-login:{}", input.login_id),
                snapshot.revision,
            ),
            snapshot,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::retain_login;
    use super::*;
    use crate::{AccountAuthenticationMethod, ChatGptAccountInfo};
    use std::collections::BTreeMap;

    // Synthetic, never sent: browser hint read from a prevalidated test record.
    const ID_TOKEN_HINT: &str = "e30.eyJleHAiOjQxMDI0NDQ4MDB9.fixture-signature";

    fn owned_task(
        owner: &ChatGptAuthRuntime,
        id: &str,
        handle: tokio::task::JoinHandle<()>,
    ) -> Arc<TaskCompletion<()>> {
        let cancellation = CancellationToken::new();
        let mut registry = owner.inner.lock();
        let generation = registry.allocate_id().expect("login identity");
        retain_login(
            &mut registry,
            generation,
            id.into(),
            Operation {
                account_revision: None,
                snapshot: ChatGptLoginSnapshot {
                    login_id: id.into(),
                    editor_id: "editor".into(),
                    account_id: "account".into(),
                    revision: 1,
                    phase: ChatGptLoginPhase::Cancelled,
                    pending_issued_client_id: None,
                    expires_at: None,
                    account: None,
                    failure: None,
                },
                record: None,
                claimed: false,
                pending_generation: None,
                cancellation,
                done: watch::channel(true).1,
            },
            handle,
        )
    }

    #[tokio::test]
    async fn cancelled_join_waiter_retains_worker_and_close_joins_every_owned_task() {
        let owner = ChatGptAuthRuntime::new();
        let failed = owned_task(
            &owner,
            "a-failed",
            tokio::spawn(async {
                panic!("injected worker failure");
            }),
        );
        let (release, released) = tokio::sync::oneshot::channel();
        let task = owned_task(
            &owner,
            "b-retained",
            tokio::spawn(async move {
                released.await.unwrap();
            }),
        );
        {
            let first = owner.join("b-retained");
            tokio::pin!(first);
            assert!(futures::poll!(first.as_mut()).is_pending());
        }
        assert!(!task.is_finished());
        let replay = failed.join().await.unwrap_err();
        let mut closing = std::pin::pin!(owner.close());
        assert!(
            futures::poll!(closing.as_mut()).is_pending(),
            "close still needs the second worker"
        );
        release.send(()).unwrap();
        let close_error = closing.await.unwrap_err();
        let join_error = close_error
            .downcast_ref::<Arc<tokio::task::JoinError>>()
            .unwrap();
        assert!(join_error.is_panic());
        assert!(Arc::ptr_eq(join_error, &replay));
        assert!(matches!(task.try_join(), Some(Ok(_))));
    }

    fn completed(runtime: &StudioRuntime, login_id: &str, account_id: &str) {
        let account = ChatGptAccountInfo {
            issuer: "https://auth.openai.com".into(),
            subject: "fixture-subject".into(),
            issued_client_id: "fixture-issued-client".into(),
            email: Some("fixture@example.test".into()),
            granted_scopes: vec![
                "openid".into(),
                "profile".into(),
                "email".into(),
                "resource.invoke".into(),
                "chatgpt.tokens.use.direct".into(),
            ],
        };
        let expires_at = crate::studio::unix_seconds() + 3600;
        let snapshot = ChatGptLoginSnapshot {
            login_id: login_id.into(),
            editor_id: "fixture-editor".into(),
            account_id: account_id.into(),
            revision: 4,
            phase: ChatGptLoginPhase::Succeeded,
            pending_issued_client_id: None,
            expires_at: Some(expires_at),
            account: Some(account.clone()),
            failure: None,
        };
        let record = ChatGptCredentialRecord {
            schema_version: 2,
            credential_generation: format!("generation-{login_id}"),
            issued_client_id: account.issued_client_id.clone(),
            account: Some(account),
            state: ChatGptCredentialState::Connected,
            ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            access_token: Some("fixture-private-access".into()),
            refresh_token: None,
            id_token: Some(ID_TOKEN_HINT.into()),
            expires_at: Some(expires_at),
            earliest_refresh_at: None,
            refresh_in_flight: false,
        };
        let account_revision = runtime
            .config_runtime
            .account_configuration_revision(&AccountIdentity::Native {
                account_id: account_id.into(),
            })
            .unwrap();
        let cancellation = CancellationToken::new();
        let mut registry = runtime.accounts.chatgpt_auth.inner.lock();
        let generation = registry.allocate_id().expect("login identity");
        retain_login(
            &mut registry,
            generation,
            login_id.into(),
            Operation {
                account_revision,
                snapshot,
                record: Some(record),
                claimed: false,
                pending_generation: None,
                cancellation,
                done: watch::channel(true).1,
            },
            tokio::spawn(async {}),
        );
    }

    fn patch(
        account_id: &str,
        revision: u64,
        authentication: AccountAuthenticationIntent,
    ) -> PatchAccountRequest {
        PatchAccountRequest {
            enabled: None,
            operation_id: format!("patch-{revision}"),
            expected_revision: revision,
            account_id: account_id.into(),
            authentication,
            remote_compaction_policy: None,
            response_idle_timeout_secs: Default::default(),
            name: AccountTextPatch::Keep,
            base_url: AccountTextPatch::Keep,
            template_id: AccountTextPatch::Keep,
            protocol: AccountTextPatch::Keep,
            secret: AccountSecretUpdate::Preserve,
            custom_models: AccountModelsPatch::Keep,
        }
    }

    #[tokio::test]
    async fn chatgpt_login_cancellation_and_account_save_isolation_use_public_commands()
    -> Result<()> {
        let home = tempfile::tempdir()?;
        let runtime = StudioRuntime::initialize(crate::StudioRuntimeOptions {
            studio_home: Some(home.path().to_owned()),
            host: crate::StudioHostKind::Test,
            ..crate::StudioRuntimeOptions::desktop()
        })
        .await?;
        let request = StartChatGptLoginRequest {
            login_id: "cancel-login".into(),
            editor_id: "cancel-editor".into(),
            account_id: "cancel-account".into(),
            confirm_legacy_rebind: false,
            request_plan_consent: false,
        };
        let started = runtime
            .accounts()
            .start_chatgpt_login(request.clone())
            .await?;
        let observation =
            runtime
                .accounts()
                .open_observation(AccountObservationTarget::ChatGptLogin {
                    login_id: request.login_id.clone(),
                })?;
        let cancelled = runtime
            .accounts()
            .cancel_chatgpt_login(CancelChatGptLoginRequest {
                login_id: request.login_id.clone(),
                editor_id: request.editor_id.clone(),
                account_id: request.account_id.clone(),
            })
            .await?;
        assert_eq!(cancelled.snapshot.phase, ChatGptLoginPhase::Cancelled);
        assert_eq!(started.stamp.resource_key, cancelled.stamp.resource_key);
        assert_eq!(started.stamp.owner_epoch, cancelled.stamp.owner_epoch);
        assert!(cancelled.stamp.revision > started.stamp.revision);
        let frame = observation.next().await?.unwrap();
        assert_eq!(
            frame,
            AccountDomainFrame::ChatGptLogin {
                stamp: cancelled.stamp.clone(),
                snapshot: cancelled.snapshot.clone()
            }
        );
        assert_eq!(
            runtime.accounts().start_chatgpt_login(request).await?,
            cancelled
        );
        observation.close().await?;

        let account_id = "chatgpt-fixture-account";
        completed(&runtime, "save-login", account_id);
        let revision = runtime.settings().read()?.config.revision;
        let mut input = AccountSettingsUpdate {
            account_id: account_id.into(),
            authentication: AccountAuthenticationIntent::ChatGpt {
                login_id: "save-login".into(),
                editor_id: "wrong-editor".into(),
            },
            template_id: Some("openai".into()),
            protocol: pl_model::protocol::providers::openai::ID.as_str().into(),
            name: "ChatGPT Fixture".into(),
            base_url: pl_model_auth::chatgpt::CHATGPT_RESOURCE.into(),
            secret: AccountSecretUpdate::Preserve,
            initial_billing_policy: Some(crate::BillingPolicy::NoCharge),
            remote_compaction_policy: None,
            response_idle_timeout_secs: None,
            custom_models: Vec::new(),
            model_connection_modes: Vec::new(),
            model_auto_compact_limits: Vec::new(),
        };
        assert!(
            runtime
                .accounts()
                .create(CreateAccountRequest {
                    operation_id: "wrong-save".into(),
                    expected_revision: revision,
                    account: input.clone()
                })
                .await
                .is_err()
        );
        assert!(
            !runtime
                .config_runtime
                .read()?
                .config
                .models
                .accounts
                .contains_key(&AccountId::new(account_id)?)
        );
        input.authentication = AccountAuthenticationIntent::ChatGpt {
            login_id: "save-login".into(),
            editor_id: "fixture-editor".into(),
        };
        // A failure returned by the save callback must release the claim without
        // consuming the authorized login. Durable recovery is tested by the Config owner.
        let failed = runtime.accounts.chatgpt_auth.with_claim(
            &input.authentication,
            account_id,
            &runtime.config_runtime,
            |claim| {
                assert!(claim.is_some());
                anyhow::bail!("injected settings save failure")
            },
        );
        let failed: anyhow::Result<()> = failed;
        assert!(
            failed
                .unwrap_err()
                .to_string()
                .contains("injected settings save failure")
        );
        assert!(
            !runtime
                .accounts
                .chatgpt_auth
                .inner
                .lock()
                .get("save-login")
                .unwrap()
                .claimed
        );
        assert!(
            runtime
                .accounts
                .chatgpt_auth
                .inner
                .lock()
                .get("save-login")
                .unwrap()
                .record
                .is_some()
        );
        runtime
            .accounts()
            .create(CreateAccountRequest {
                operation_id: "correct-save".into(),
                expected_revision: revision,
                account: input,
            })
            .await?;
        let snapshot = runtime.config_runtime.read()?;
        let account = &snapshot.config.models.accounts[&AccountId::new(account_id)?];
        assert_eq!(account.authentication, AccountAuthenticationMethod::ChatGpt);
        assert_eq!(account.billing_kind()?, crate::BillingKind::NoCharge);
        assert_eq!(account.billing_policy, Some(crate::BillingPolicy::NoCharge));
        assert!(account.bearer_token.is_none());
        let session = account.chatgpt_session.clone().unwrap();
        assert_eq!(session.access_token().await?, "fixture-private-access");
        let wire = serde_json::to_string(&runtime.settings().read()?)?;
        assert!(!wire.contains("fixture-private"));
        assert!(!wire.contains(ID_TOKEN_HINT));
        assert!(
            runtime
                .accounts()
                .patch(patch(
                    account_id,
                    snapshot.revision - 1,
                    AccountAuthenticationIntent::ApiKey
                ))
                .await
                .is_err()
        );
        assert_eq!(session.access_token().await?, "fixture-private-access");
        runtime
            .accounts()
            .patch(patch(
                account_id,
                snapshot.revision,
                AccountAuthenticationIntent::ApiKey,
            ))
            .await?;
        let api = runtime.config_runtime.read()?;
        let account = &api.config.models.accounts[&AccountId::new(account_id)?];
        assert_eq!(account.authentication, AccountAuthenticationMethod::ApiKey);
        assert_eq!(account.billing_policy, Some(crate::BillingPolicy::NoCharge));
        assert_eq!(account.billing_kind()?, crate::BillingKind::NoCharge);
        assert!(account.bearer_token.is_none());
        assert!(account.chatgpt_account.is_none());
        assert_eq!(session.access_token().await, Err(ChatGptAuthError::Revoked));
        assert!(
            runtime
                .accounts()
                .patch(patch(
                    account_id,
                    api.revision,
                    AccountAuthenticationIntent::ChatGpt {
                        login_id: "save-login".into(),
                        editor_id: "fixture-editor".into(),
                    }
                ))
                .await
                .is_err()
        );
        completed(&runtime, "second-login", account_id);
        runtime
            .accounts()
            .patch(patch(
                account_id,
                api.revision,
                AccountAuthenticationIntent::ChatGpt {
                    login_id: "second-login".into(),
                    editor_id: "fixture-editor".into(),
                },
            ))
            .await?;
        let subscribed = runtime.config_runtime.read()?;
        assert_eq!(
            subscribed.config.models.accounts[&AccountId::new(account_id)?].authentication,
            AccountAuthenticationMethod::ChatGpt
        );
        let reauth = StartChatGptLoginRequest {
            login_id: "reauth-login".into(),
            editor_id: "reauth-editor".into(),
            account_id: account_id.into(),
            confirm_legacy_rebind: false,
            request_plan_consent: false,
        };
        let auth = &runtime.accounts.chatgpt_auth;
        *auth.opened_url.lock() = None;
        let config = &runtime.config_runtime;
        // A pending registration is isolated from the canonical identity and owner.
        let pending = ChatGptCredentialRecord::pending(
            "fixture-unverified-client".into(),
            config.chatgpt_host_id()?,
        )?;
        config.save_chatgpt_pending_registration(account_id, &pending)?;
        let active = config.read()?;
        let saved = &active.canonical_config().models.accounts[&AccountId::new(account_id)?];
        assert_eq!(
            saved.chatgpt_account.as_ref().unwrap().issued_client_id,
            "fixture-issued-client"
        );
        assert_eq!(
            saved
                .chatgpt_session
                .as_ref()
                .unwrap()
                .access_token()
                .await?,
            "fixture-private-access"
        );
        runtime
            .accounts()
            .start_chatgpt_login(reauth.clone())
            .await?;
        let observation =
            runtime
                .accounts()
                .open_observation(AccountObservationTarget::ChatGptLogin {
                    login_id: reauth.login_id.clone(),
                })?;
        let authorization_url = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(AccountDomainFrame::ChatGptLogin { snapshot, .. }) =
                    observation.next().await?
                    && snapshot.phase == ChatGptLoginPhase::AwaitingBrowser
                {
                    let wire = serde_json::to_string(&snapshot)?;
                    assert!(!wire.contains("fixture-private"));
                    assert!(!wire.contains(ID_TOKEN_HINT));
                    return auth
                        .opened_url
                        .lock()
                        .clone()
                        .context("No browser URL was opened");
                }
            }
        })
        .await??;
        let url = url::Url::parse(&authorization_url)?;
        let params: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["client_id"], "fixture-issued-client");
        assert_eq!(params["resource"], pl_model_auth::chatgpt::CHATGPT_RESOURCE);
        assert_eq!(params["ext_agent_host_id"], config.chatgpt_host_id()?);
        assert_eq!(params["id_token_hint"], ID_TOKEN_HINT);
        assert_eq!(params["login_hint"], "fixture@example.test");
        assert!(!params.contains_key("agent_name_hint"));
        assert!(!params.contains_key("prompt"));
        runtime
            .accounts()
            .cancel_chatgpt_login(CancelChatGptLoginRequest {
                login_id: reauth.login_id,
                editor_id: reauth.editor_id,
                account_id: reauth.account_id,
            })
            .await?;
        observation.close().await?;
        runtime
            .accounts()
            .discard_chatgpt_pending_registration(account_id.into())
            .await?;
        assert!(
            config
                .load_chatgpt_pending_registration(account_id)?
                .is_none()
        );
        // This fixture has no refresh grant, so the real owner only signs out locally.
        let result = runtime
            .accounts()
            .sign_out_chatgpt(account_id.into())
            .await?;
        assert_eq!(result, ChatGptSignOutResult::LocalOnly);
        let state = config.read()?;
        let signed_out = &state.config.models.accounts[&AccountId::new(account_id)?];
        assert_eq!(
            connection_state(signed_out),
            Some(ChatGptConnectionState::SignedOut)
        );
        let record = signed_out.chatgpt_credentials.as_ref().unwrap();
        assert!(record.access_token.is_none());
        assert!(record.refresh_token.is_none());
        assert!(record.id_token.is_none());
        assert_eq!(record.issued_client_id, "fixture-issued-client");
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[test]
    fn legacy_status_cannot_publish_an_active_siwc_identity() {
        let mut account = AccountConfig::deepseek_template();
        account.authentication = AccountAuthenticationMethod::ChatGpt;
        account.chatgpt_needs_migration = true;
        account.chatgpt_account = Some(ChatGptAccountInfo {
            issuer: "https://auth.openai.com".into(),
            subject: "historical-subject".into(),
            issued_client_id: "historical-client".into(),
            email: None,
            granted_scopes: Vec::new(),
        });
        assert_eq!(
            connection_state(&account),
            Some(ChatGptConnectionState::NeedsMigration)
        );
        assert!(account_info(&account).is_none());
        assert!(account.discovery_profile().unwrap().is_none());
    }

    #[test]
    fn remote_confirmation_is_not_inferred_from_local_cleanup() {
        assert_eq!(
            sign_out_result(ChatGptSignOut::RemoteConfirmed),
            ChatGptSignOutResult::RemoteConfirmed
        );
        assert_eq!(
            sign_out_result(ChatGptSignOut::LocalOnly),
            ChatGptSignOutResult::LocalOnly
        );
    }

    #[tokio::test]
    async fn verified_registration_without_protected_payload_is_reused_by_the_login_command()
    -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut config = crate::StudioConfig::default_config()?;
        let account_id = AccountId::new("verified-no-secret")?;
        let template = pl_model::config::builtin_account_catalog()?
            .templates
            .into_iter()
            .find(|template| template.id.as_str() == "openai")
            .context("OpenAI template")?;
        let mut account = template.account;
        account.authentication = AccountAuthenticationMethod::ChatGpt;
        account.base_url = pl_model_auth::chatgpt::CHATGPT_RESOURCE.into();
        account.bearer_token = None;
        account.bearer_token_env = None;
        let identity = ChatGptAccountInfo {
            issuer: "https://auth.openai.com".into(),
            subject: "verified-fixture-subject".into(),
            issued_client_id: "verified-fixture-client".into(),
            email: Some("reauth-fixture@example.test".into()),
            granted_scopes: Vec::new(),
        };
        account.chatgpt_account = Some(identity.clone());
        config.models.accounts.insert(account_id.clone(), account);
        std::fs::write(
            home.path().join(pl_studio_config::STUDIO_CONFIG_FILE_NAME),
            pl_studio_config::current_document::main::serialize_persisted_config(&config)?,
        )?;
        let runtime = StudioRuntime::initialize(crate::StudioRuntimeOptions {
            studio_home: Some(home.path().to_owned()),
            host: crate::StudioHostKind::Test,
            ..crate::StudioRuntimeOptions::desktop()
        })
        .await?;

        let saved = runtime.config_runtime.read()?;
        let saved_account = &saved.canonical_config().models.accounts[&account_id];
        assert!(saved_account.chatgpt_credentials.is_none());
        assert_eq!(saved_account.chatgpt_account.as_ref(), Some(&identity));
        assert_eq!(
            verified_registration_hint(Some(saved_account), false)
                .unwrap()
                .account,
            Some(identity),
        );
        let input = StartChatGptLoginRequest {
            login_id: "verified-reauth".into(),
            editor_id: "verified-editor".into(),
            account_id: account_id.to_string(),
            confirm_legacy_rebind: false,
            request_plan_consent: false,
        };
        runtime
            .accounts()
            .start_chatgpt_login(input.clone())
            .await?;
        let observation =
            runtime
                .accounts()
                .open_observation(AccountObservationTarget::ChatGptLogin {
                    login_id: input.login_id.clone(),
                })?;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(AccountDomainFrame::ChatGptLogin { snapshot, .. }) =
                observation.next().await?
            {
                if snapshot.phase == ChatGptLoginPhase::AwaitingBrowser {
                    return Ok::<_, anyhow::Error>(());
                }
                anyhow::ensure!(
                    !snapshot.phase.is_terminal(),
                    "login ended before browser admission"
                );
            }
            anyhow::bail!("login observation closed");
        })
        .await??;
        let browser = runtime
            .accounts
            .chatgpt_auth
            .opened_url
            .lock()
            .clone()
            .context("browser URL")?;
        let url = url::Url::parse(&browser)?;
        let params: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["client_id"], "verified-fixture-client");
        assert_eq!(params["login_hint"], "reauth-fixture@example.test");
        assert!(!params.contains_key("agent_name_hint"));
        assert!(!params.contains_key("id_token_hint"));
        runtime
            .accounts()
            .cancel_chatgpt_login(CancelChatGptLoginRequest {
                login_id: input.login_id,
                editor_id: input.editor_id,
                account_id: input.account_id,
            })
            .await?;
        observation.close().await?;
        runtime.shutdown_runtime().await?;
        Ok(())
    }
}
