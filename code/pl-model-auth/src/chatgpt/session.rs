use super::{
    CHATGPT_ISSUER, CHATGPT_RESOURCE, CODEX_CLIENT_ID, CODEX_RESOURCE, ChatGptAuthError,
    DIRECT_SCOPE, TokenResponse, exchange, now, oauth_client,
};
use super::{ChatGptAccountInfo, CodexAccountInfo};
use oauth2::TokenResponse as _;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::watch;

/// Bounded wait for the account lock shared with host replacement and delete.
const LOCK_DEADLINE: Duration = Duration::from_secs(30);
const LOCK_RETRY: Duration = Duration::from_millis(25);

/// A complete protected keyring payload, never a settings/document/wire value.
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatGptCredentialRecord {
    pub schema_version: u32,
    pub registration_id: String,
    pub account: ChatGptAccountInfo,
    pub ext_agent_host_id: String,
    pub access_token: String,
    pub refresh_token: String,
    pub id_token: String,
    pub scopes: Vec<String>,
    pub expires_at: i64,
    pub earliest_refresh_at: Option<i64>,
    /// Persisted *before* sending a rotating refresh. Any ambiguous failure requires login,
    /// including across process restart; the old one-use refresh is never replayed.
    pub refresh_in_flight: bool,
}

impl std::fmt::Debug for ChatGptCredentialRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChatGptCredentialRecord(<redacted>)")
    }
}

impl ChatGptCredentialRecord {
    pub(super) fn from_response(
        account: ChatGptAccountInfo,
        host_id: String,
        id_token: String,
        response: TokenResponse,
        saved_at: i64,
    ) -> Result<Self, ChatGptAuthError> {
        if response.token_type() != &oauth2::basic::BasicTokenType::Bearer {
            return Err(ChatGptAuthError::InvalidIdentity);
        }
        let scopes: Vec<_> = response
            .scopes()
            .into_iter()
            .flatten()
            .map(|scope| scope.as_str().to_owned())
            .collect();
        if account.codex.is_none() && !scopes.iter().any(|scope| scope == DIRECT_SCOPE) {
            return Err(ChatGptAuthError::MissingPlanPermission);
        }
        let expires = response
            .expires_in()
            .filter(|expiry| expiry.as_secs() > 0)
            .ok_or(ChatGptAuthError::InvalidIdentity)?
            .as_secs();
        let refresh_token = response
            .refresh_token()
            .filter(|token| !token.secret().is_empty())
            .ok_or(ChatGptAuthError::InvalidIdentity)?
            .secret()
            .clone();
        let record = Self {
            schema_version: 1,
            // Cryptographically random, opaque local ownership generation; not the OAuth client ID.
            registration_id: oauth2::CsrfToken::new_random().secret().clone(),
            account,
            ext_agent_host_id: host_id,
            access_token: response.access_token().secret().clone(),
            refresh_token,
            id_token,
            scopes,
            expires_at: saved_at
                .checked_add(i64::try_from(expires).map_err(|_| ChatGptAuthError::InvalidIdentity)?)
                .ok_or(ChatGptAuthError::InvalidIdentity)?,
            earliest_refresh_at: response.extra_fields().earliest_refresh_at,
            refresh_in_flight: false,
        };
        record.validate()?;
        Ok(record)
    }

    pub fn validate(&self) -> Result<(), ChatGptAuthError> {
        if self.schema_version != 1
            || self.registration_id.is_empty()
            || self.account.issuer != CHATGPT_ISSUER
            || self.account.subject.is_empty()
            || self.account.client_id.is_empty()
            || self.account.client_id == "dynamic_agent_client"
            || self.access_token.is_empty()
            || self.refresh_token.is_empty()
            || self.id_token.is_empty()
        {
            return Err(ChatGptAuthError::InvalidIdentity);
        }
        if self.account.codex.as_ref().is_some_and(|codex| {
            self.account.client_id != CODEX_CLIENT_ID || codex.account_id.is_empty()
        }) || (self.account.codex.is_none() && self.account.client_id == CODEX_CLIENT_ID)
        {
            return Err(ChatGptAuthError::InvalidIdentity);
        }
        if !self.account.plan_usage_enabled
            || (self.account.codex.is_none()
                && !self.scopes.iter().any(|scope| scope == DIRECT_SCOPE))
        {
            return Err(ChatGptAuthError::MissingPlanPermission);
        }
        Ok(())
    }
}

/// Injected by the host. All IO is strict durable read/write, never a process lease.
/// `persist` must compare the current protected registration ID before replacing it, and
/// read back the complete record from the durable store before returning success.
/// Host replacement/delete and this capability must hold the same `lock_path` file lock.
pub trait ChatGptCredentialStorage: Send + Sync {
    fn load(&self) -> Result<ChatGptCredentialRecord, ChatGptAuthError>;
    fn persist(
        &self,
        expected_registration: &str,
        record: &ChatGptCredentialRecord,
    ) -> Result<(), ChatGptAuthError>;
}

#[derive(Clone)]
pub struct ChatGptSession {
    inner: Arc<SessionInner>,
}

struct SessionInner {
    registration: String,
    identity: ChatGptAccountInfo,
    storage: Arc<dyn ChatGptCredentialStorage>,
    lock_path: PathBuf,
    /// Owner-level merge slot for overlapping token resolutions. Registration, release and
    /// abandonment all run under this lock and never across an await, so a caller cannot
    /// join a resolution that is being abandoned, or miss one that is being published.
    inflight: Mutex<Option<Arc<Resolution>>>,
    revoked: AtomicBool,
    failed: AtomicBool,
}

/// One owner-level token resolution. The account lock, the strict durable reads and any
/// rotation belong to the resolution, so a caller that stops waiting cannot interrupt them.
struct Resolution {
    /// Final outcome, retained for callers that subscribe before it is published.
    outcome: watch::Sender<Option<Result<String, ChatGptAuthError>>>,
    /// Callers currently waiting for this resolution. Only read and registered under
    /// `SessionInner::inflight`, except for the withdrawal in `Waiter::drop`.
    waiters: AtomicUsize,
}

impl Resolution {
    fn new() -> Self {
        Self {
            outcome: watch::channel(None).0,
            waiters: AtomicUsize::new(0),
        }
    }
}

/// A caller's registration on one resolution. Dropping it, including when the caller's
/// future is cancelled, only withdraws that caller's wait.
struct Waiter {
    resolution: Arc<Resolution>,
}

impl Waiter {
    async fn wait(&self) -> Result<String, ChatGptAuthError> {
        let mut outcome = self.resolution.outcome.subscribe();
        loop {
            if let Some(result) = outcome.borrow_and_update().clone() {
                return result;
            }
            // The sender lives in the resolution this waiter holds, so it only closes
            // after this waiter is already gone.
            outcome
                .changed()
                .await
                .map_err(|_| ChatGptAuthError::Storage)?;
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.resolution.waiters.fetch_sub(1, Ordering::SeqCst);
    }
}

enum ResolutionOutcome {
    Token(String),
    Failed(ChatGptAuthError),
    /// Every caller stopped waiting before the one-use refresh marker was committed.
    Abandoned,
}

enum LockAttempt {
    Acquired(std::fs::File),
    Contended,
    Abandoned,
}

/// Keeps the merge slot and the waiters consistent when a resolution ends, including when
/// it ends by panic.
struct SlotGuard<'a> {
    owner: &'a SessionInner,
    resolution: &'a Arc<Resolution>,
    published: bool,
}

impl SlotGuard<'_> {
    fn finish(&mut self, outcome: ResolutionOutcome) {
        // Release the slot before publishing: requests that arrive afterwards must strictly
        // re-read instead of reusing this resolution's result.
        self.owner.release(self.resolution);
        self.published = true;
        self.resolution.outcome.send_replace(Some(match outcome {
            ResolutionOutcome::Token(token) => Ok(token),
            ResolutionOutcome::Failed(error) => Err(error),
            // No caller can observe this: abandoning requires zero registered waiters
            // under the same slot lock that admits new ones. An error keeps a defect
            // from leaving a waiter without an outcome.
            ResolutionOutcome::Abandoned => Err(ChatGptAuthError::Storage),
        }));
    }
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        self.owner.release(self.resolution);
        if !self.published {
            self.resolution
                .outcome
                .send_replace(Some(Err(ChatGptAuthError::Storage)));
        }
    }
}

impl SessionInner {
    /// Register this caller on the owner's current resolution, or start one.
    fn join_or_start(&self) -> (Arc<Resolution>, bool) {
        let mut slot = self
            .inflight
            .lock()
            .expect("merge slot critical section cannot panic");
        if let Some(current) = slot.as_ref() {
            current.waiters.fetch_add(1, Ordering::SeqCst);
            return (current.clone(), false);
        }
        let resolution = Arc::new(Resolution::new());
        resolution.waiters.fetch_add(1, Ordering::SeqCst);
        *slot = Some(resolution.clone());
        (resolution, true)
    }

    fn release(&self, resolution: &Arc<Resolution>) {
        let mut slot = self
            .inflight
            .lock()
            .expect("merge slot critical section cannot panic");
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, resolution))
        {
            *slot = None;
        }
    }

    /// True when no caller still waits, so nothing observable is left to do. Runs under the
    /// slot lock, so a caller that joins concurrently either keeps the resolution alive or
    /// starts its own strict re-read.
    fn abandon_if_unobserved(&self, resolution: &Arc<Resolution>) -> bool {
        let mut slot = self
            .inflight
            .lock()
            .expect("merge slot critical section cannot panic");
        if resolution.waiters.load(Ordering::SeqCst) != 0 {
            return false;
        }
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, resolution))
        {
            *slot = None;
        }
        true
    }
}

impl std::fmt::Debug for ChatGptSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChatGptSession(<redacted>)")
    }
}
impl PartialEq for ChatGptSession {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}
impl Eq for ChatGptSession {}

impl ChatGptSession {
    /// Opaque local connection generation, safe only as an input to isolation fingerprints.
    pub fn registration_id(&self) -> &str {
        &self.inner.registration
    }
    pub fn new(
        record: &ChatGptCredentialRecord,
        storage: Arc<dyn ChatGptCredentialStorage>,
        lock_path: PathBuf,
    ) -> Result<Self, ChatGptAuthError> {
        record.validate()?;
        Ok(Self {
            inner: Arc::new(SessionInner {
                registration: record.registration_id.clone(),
                identity: record.account.clone(),
                storage,
                lock_path,
                inflight: Mutex::new(None),
                revoked: AtomicBool::new(false),
                failed: AtomicBool::new(false),
            }),
        })
    }

    pub fn revoke(&self) {
        self.inner.revoked.store(true, Ordering::Release);
    }

    pub fn validate_account_resource(
        account: &ChatGptAccountInfo,
        base_url: &str,
    ) -> Result<(), ChatGptAuthError> {
        let resource = if account.codex.is_some() {
            CODEX_RESOURCE
        } else {
            CHATGPT_RESOURCE
        };
        if base_url != resource {
            return Err(ChatGptAuthError::UnsupportedResource);
        }
        Ok(())
    }

    pub fn validate_resource(&self, base_url: &str) -> Result<(), ChatGptAuthError> {
        Self::validate_account_resource(&self.inner.identity, base_url)
    }

    pub fn codex_account(&self) -> Option<&CodexAccountInfo> {
        self.inner.identity.codex.as_ref()
    }

    /// Route clones share this owner. Interprocess locking precedes strict re-read, so no
    /// process may reuse its cached refresh token after another process rotates it.
    pub async fn access_token(&self) -> Result<String, ChatGptAuthError> {
        self.access_token_with_http(Arc::new(exchange)).await
    }

    async fn access_token_with_http<F, Fut>(&self, http: Arc<F>) -> Result<String, ChatGptAuthError>
    where
        F: Fn(oauth2::HttpRequest) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<oauth2::HttpResponse, ChatGptAuthError>>
            + Send
            + 'static,
    {
        let (resolution, leader) = self.inner.join_or_start();
        let waiter = Waiter {
            resolution: resolution.clone(),
        };
        if leader {
            // The resolution owns the account lock, the strict durable reads and any
            // rotation. Cancelling a turn therefore only drops that turn's wait.
            let owner = self.inner.clone();
            tokio::spawn(async move { resolve(owner, resolution, http).await });
        }
        let token = waiter.wait().await;
        drop(waiter);
        if self.inner.revoked.load(Ordering::Acquire) {
            return Err(ChatGptAuthError::Revoked);
        }
        token
    }
}

/// Runs one owner-level resolution to a terminal outcome. The task is owned by the merge
/// slot: it ends when the resolution ends, and it is bounded by the lock deadline and the
/// refresh operation budget.
async fn resolve<F, Fut>(owner: Arc<SessionInner>, resolution: Arc<Resolution>, http: Arc<F>)
where
    F: Fn(oauth2::HttpRequest) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<oauth2::HttpResponse, ChatGptAuthError>>
        + Send
        + 'static,
{
    let mut slot = SlotGuard {
        owner: &owner,
        resolution: &resolution,
        published: false,
    };
    let outcome = resolve_locked(&owner, &resolution, &*http).await;
    slot.finish(outcome);
}

async fn resolve_locked<F, Fut>(
    owner: &Arc<SessionInner>,
    resolution: &Arc<Resolution>,
    http: &F,
) -> ResolutionOutcome
where
    F: Fn(oauth2::HttpRequest) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<oauth2::HttpResponse, ChatGptAuthError>>
        + Send
        + 'static,
{
    if owner.revoked.load(Ordering::Acquire) {
        return ResolutionOutcome::Failed(ChatGptAuthError::Revoked);
    }
    if owner.failed.load(Ordering::Acquire) {
        return ResolutionOutcome::Failed(ChatGptAuthError::ReauthorizationRequired);
    }
    let _lock = match acquire_lock(owner, resolution).await {
        Ok(lock) => lock,
        Err(outcome) => return outcome,
    };
    if owner.abandon_if_unobserved(resolution) {
        return ResolutionOutcome::Abandoned;
    }
    let mut record = match blocking_io({
        let storage = owner.storage.clone();
        move || storage.load()
    })
    .await
    {
        Ok(Ok(record)) => record,
        Ok(Err(error)) | Err(error) => return ResolutionOutcome::Failed(error),
    };
    if let Err(error) = record.validate() {
        return ResolutionOutcome::Failed(error);
    }
    if record.registration_id != owner.registration
        || record.account != owner.identity
        || owner.revoked.load(Ordering::Acquire)
    {
        return ResolutionOutcome::Failed(ChatGptAuthError::Revoked);
    }
    if record.refresh_in_flight {
        return ResolutionOutcome::Failed(ChatGptAuthError::ReauthorizationRequired);
    }
    let time = now();
    if record.expires_at > time + 60
        || record
            .earliest_refresh_at
            .is_some_and(|earliest| time < earliest && record.expires_at > time)
    {
        return ResolutionOutcome::Token(record.access_token);
    }
    if record
        .earliest_refresh_at
        .is_some_and(|earliest| time < earliest)
    {
        return ResolutionOutcome::Failed(ChatGptAuthError::Expired);
    }
    // Commit point. From here on the rotation must finish or leave the durable one-use
    // marker behind, so no caller can still withdraw it.
    if owner.abandon_if_unobserved(resolution) {
        return ResolutionOutcome::Abandoned;
    }
    record.refresh_in_flight = true;
    if let Err(error) = blocking_io({
        let storage = owner.storage.clone();
        let expected = owner.registration.clone();
        let marked = record.clone();
        move || storage.persist(&expected, &marked)
    })
    .await
    .and_then(|result| result)
    {
        return ResolutionOutcome::Failed(error);
    }
    // Cancellation after this point also leaves the durable one-use marker intact.
    owner.failed.store(true, Ordering::Release);
    let mut next = match super::within_operation_limit(async {
        let client = oauth_client(&record.account.client_id);
        let refresh_token = oauth2::RefreshToken::new(record.refresh_token.clone());
        let mut grant = client.exchange_refresh_token(&refresh_token);
        if record.account.codex.is_none() {
            grant = grant.add_extra_param("resource", CHATGPT_RESOURCE);
        }
        let response = grant
            .request_async(http)
            .await
            .map_err(|_| ChatGptAuthError::ReauthorizationRequired)?;
        // A refresh ID token, if present, must still validate against the selected registration.
        // Ordinary refreshes may omit it. Never replace a retained token with unverified bytes.
        let retained_id_token = if let Some(id_token) = &response.extra_fields().id_token {
            let metadata = openidconnect::core::CoreProviderMetadata::discover_async(
                openidconnect::IssuerUrl::new(CHATGPT_ISSUER.into())
                    .map_err(|_| ChatGptAuthError::InvalidIdentity)?,
                http,
            )
            .await
            .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
            let client = openidconnect::core::CoreClient::from_provider_metadata(
                metadata,
                openidconnect::ClientId::new(record.account.client_id.clone()),
                None,
            );
            // OIDC refresh responses need not repeat the original authorization nonce.
            let verifier = client.id_token_verifier();
            let claims = id_token
                .claims(&verifier, |_: Option<&openidconnect::Nonce>| Ok(()))
                .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
            if claims.subject().as_str() != record.account.subject {
                return Err(ChatGptAuthError::InvalidIdentity);
            }
            if let Some(codex) = &record.account.codex
                && claims
                    .additional_claims()
                    .auth
                    .as_ref()
                    .and_then(|auth| auth.chatgpt_account_id.as_ref())
                    != Some(&codex.account_id)
            {
                return Err(ChatGptAuthError::InvalidIdentity);
            }
            if let Some(expected) = claims.access_token_hash() {
                let actual = openidconnect::AccessTokenHash::from_token(
                    response.access_token(),
                    id_token
                        .signing_alg()
                        .map_err(|_| ChatGptAuthError::InvalidIdentity)?,
                    id_token
                        .signing_key(&verifier)
                        .map_err(|_| ChatGptAuthError::InvalidIdentity)?,
                )
                .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
                if &actual != expected {
                    return Err(ChatGptAuthError::InvalidIdentity);
                }
            }
            id_token.to_string()
        } else {
            record.id_token.clone()
        };
        ChatGptCredentialRecord::from_response(
            record.account,
            record.ext_agent_host_id,
            retained_id_token,
            response,
            now(),
        )
    })
    .await
    {
        Ok(next) => next,
        Err(error) => return ResolutionOutcome::Failed(error),
    };
    next.registration_id = owner.registration.clone();
    if owner.revoked.load(Ordering::Acquire) {
        return ResolutionOutcome::Failed(ChatGptAuthError::Revoked);
    }
    if let Err(error) = blocking_io({
        let storage = owner.storage.clone();
        let expected = owner.registration.clone();
        let rotated = next.clone();
        move || storage.persist(&expected, &rotated)
    })
    .await
    .and_then(|result| result)
    {
        return ResolutionOutcome::Failed(error);
    }
    owner.failed.store(false, Ordering::Release);
    ResolutionOutcome::Token(next.access_token)
}

/// The account lock is shared with host replacement and delete. Both the open and each
/// attempt run on a blocking thread, and an attempt is skipped once no caller still waits,
/// so a cancelled turn never leaves a worker holding the lock.
async fn acquire_lock(
    owner: &Arc<SessionInner>,
    resolution: &Arc<Resolution>,
) -> Result<std::fs::File, ResolutionOutcome> {
    let deadline = tokio::time::Instant::now() + LOCK_DEADLINE;
    loop {
        let attempt = tokio::task::spawn_blocking({
            let owner = owner.clone();
            let resolution = resolution.clone();
            let path = owner.lock_path.clone();
            move || {
                if owner.abandon_if_unobserved(&resolution) {
                    return Ok(LockAttempt::Abandoned);
                }
                let mut options = std::fs::OpenOptions::new();
                options.read(true).write(true).create(true).truncate(false);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let file = options.open(path).map_err(|_| ChatGptAuthError::Storage)?;
                match fs4::FileExt::try_lock(&file) {
                    Ok(()) => Ok(LockAttempt::Acquired(file)),
                    Err(fs4::TryLockError::WouldBlock) => Ok(LockAttempt::Contended),
                    Err(_) => Err(ChatGptAuthError::Storage),
                }
            }
        })
        .await;
        match attempt {
            Ok(Ok(LockAttempt::Acquired(file))) => return Ok(file),
            Ok(Ok(LockAttempt::Abandoned)) => return Err(ResolutionOutcome::Abandoned),
            Ok(Ok(LockAttempt::Contended)) => {}
            Ok(Err(error)) => return Err(ResolutionOutcome::Failed(error)),
            // The blocking worker panicked; the account lock was never published.
            Err(_) => return Err(ResolutionOutcome::Failed(ChatGptAuthError::Storage)),
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(ResolutionOutcome::Failed(ChatGptAuthError::Storage));
        }
        tokio::time::sleep(LOCK_RETRY).await;
    }
}

/// File locks and protected credential storage are synchronous; they must not run on an
/// async executor thread.
async fn blocking_io<T, W>(work: W) -> Result<T, ChatGptAuthError>
where
    T: Send + 'static,
    W: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ChatGptAuthError::Storage)
}

impl pl_protocol::credential::BearerCredential for ChatGptSession {
    fn registration_id(&self) -> &str {
        ChatGptSession::registration_id(self)
    }

    fn workspace_id(&self) -> Option<&str> {
        self.codex_account()
            .map(|account| account.account_id.as_str())
    }

    fn token<'a>(&'a self, resource: &'a str) -> pl_protocol::credential::TokenFuture<'a> {
        Box::pin(async move {
            self.validate_resource(resource)
                .map_err(|error| pl_protocol::PureError::ConfigError(error.to_string()))?;
            self.access_token()
                .await
                .map_err(|error| pl_protocol::PureError::ConfigError(error.to_string()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;

    struct Storage {
        record: Mutex<ChatGptCredentialRecord>,
        reads: AtomicUsize,
        writes: AtomicUsize,
        fail_write: usize,
    }
    impl ChatGptCredentialStorage for Storage {
        fn load(&self) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(self.record.lock().unwrap().clone())
        }
        fn persist(
            &self,
            expected: &str,
            record: &ChatGptCredentialRecord,
        ) -> Result<(), ChatGptAuthError> {
            let write = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
            if write == self.fail_write {
                return Err(ChatGptAuthError::Storage);
            }
            let mut current = self.record.lock().unwrap();
            if current.registration_id != expected {
                return Err(ChatGptAuthError::Revoked);
            }
            *current = record.clone();
            Ok(())
        }
    }

    /// Parks the durable read on the calling thread until the test releases it.
    struct GatedStorage {
        inner: Storage,
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }
    impl ChatGptCredentialStorage for GatedStorage {
        fn load(&self) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
            if let Some(entered) = self.entered.lock().unwrap().take() {
                let _ = entered.send(());
            }
            if let Some(gate) = self.gate.lock().unwrap().take() {
                let _ = gate.recv();
            }
            self.inner.load()
        }
        fn persist(
            &self,
            expected: &str,
            record: &ChatGptCredentialRecord,
        ) -> Result<(), ChatGptAuthError> {
            self.inner.persist(expected, record)
        }
    }

    fn record() -> ChatGptCredentialRecord {
        ChatGptCredentialRecord {
            schema_version: 1,
            registration_id: "fixture-generation".into(),
            account: ChatGptAccountInfo {
                issuer: CHATGPT_ISSUER.into(),
                subject: "fixture-sub".into(),
                client_id: "fixture-client".into(),
                email: None,
                plan_usage_enabled: true,
                codex: None,
            },
            ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            access_token: "old-access".into(),
            refresh_token: "one-use-refresh".into(),
            id_token: "retained-verified-id-token".into(),
            scopes: vec![DIRECT_SCOPE.into()],
            expires_at: now() - 1,
            earliest_refresh_at: None,
            refresh_in_flight: false,
        }
    }
    fn storage(fail_write: usize) -> Arc<Storage> {
        Arc::new(Storage {
            record: Mutex::new(record()),
            reads: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
            fail_write,
        })
    }

    fn refresh_http(calls: &AtomicUsize, request: oauth2::HttpRequest) -> oauth2::HttpResponse {
        calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(request.uri().to_string(), super::super::TOKEN);
        let form: std::collections::BTreeMap<_, _> = url::form_urlencoded::parse(request.body())
            .into_owned()
            .collect();
        assert_eq!(form["refresh_token"], "one-use-refresh");
        assert_eq!(form["client_id"], "fixture-client");
        assert_eq!(form["resource"], CHATGPT_RESOURCE);
        assert!(!form.contains_key("scope"));
        oauth2::http::Response::builder().status(200).header("content-type", "application/json")
            .body(serde_json::to_vec(&json!({
                "access_token": "new-access", "refresh_token": "rotated-refresh", "token_type": "Bearer",
                "scope": DIRECT_SCOPE, "expires_in": 3600, "earliest_refresh_at": now() + 1200
            })).unwrap()).unwrap()
    }

    /// Bounded wait until the account lock can be taken again; a timeout is a failure.
    async fn wait_for_free_lock(path: &std::path::Path) -> std::fs::File {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap();
            match fs4::FileExt::try_lock(&file) {
                Ok(()) => return file,
                Err(_) if tokio::time::Instant::now() < deadline => {
                    drop(file);
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(error) => panic!("a cancelled turn left the account lock held: {error:?}"),
            }
        }
    }

    /// Test-only deadline so a resolution that never publishes fails instead of hanging.
    async fn settle<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(60), future)
            .await
            .expect("token resolution did not settle")
    }

    #[tokio::test]
    async fn refresh_rotates_once_across_route_clones_and_independent_owners() {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let path = directory.path().join("account.lock");
        let first = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
        let second = ChatGptSession::new(&record(), storage.clone(), path).unwrap();
        let cloned = first.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                async move { Ok(refresh_http(&calls, request)) }
            })
        };
        let (one, two, three) = tokio::join!(
            first.access_token_with_http(http.clone()),
            second.access_token_with_http(http.clone()),
            cloned.access_token_with_http(http.clone())
        );
        assert_eq!(
            [one.unwrap(), two.unwrap(), three.unwrap()],
            ["new-access", "new-access", "new-access"]
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // Independent owners do not merge: one resolves and rotates, the other strictly re-reads.
        assert_eq!(storage.reads.load(Ordering::SeqCst), 2);
        let stored = storage.record.lock().unwrap();
        assert_eq!(stored.refresh_token, "rotated-refresh");
        assert!(stored.earliest_refresh_at.unwrap() > now());
        assert!(!stored.refresh_in_flight);
        assert_eq!(storage.writes.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn overlapping_turns_share_one_strict_read_and_one_rotation() {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let session = ChatGptSession::new(
            &record(),
            storage.clone(),
            directory.path().join("account.lock"),
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                async move { Ok(refresh_http(&calls, request)) }
            })
        };
        let (one, two, three) = tokio::join!(
            session.access_token_with_http(http.clone()),
            session.access_token_with_http(http.clone()),
            session.access_token_with_http(http.clone())
        );
        assert_eq!(
            [one.unwrap(), two.unwrap(), three.unwrap()],
            ["new-access", "new-access", "new-access"]
        );
        assert_eq!(storage.reads.load(Ordering::SeqCst), 1);
        assert_eq!(storage.writes.load(Ordering::SeqCst), 2);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // A later request is independent: it strictly re-reads instead of reusing the merged outcome.
        assert_eq!(
            session.access_token_with_http(http.clone()).await.unwrap(),
            "new-access"
        );
        assert_eq!(storage.reads.load(Ordering::SeqCst), 2);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn cancelling_one_turn_never_poisons_the_account_rotation() {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let session = ChatGptSession::new(
            &record(),
            storage.clone(),
            directory.path().join("account.lock"),
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let release = Arc::new(tokio::sync::Notify::new());
        let http = {
            let calls = calls.clone();
            let entered = entered.clone();
            let release = release.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                let entered = entered.clone();
                let release = release.clone();
                async move {
                    if let Some(entered) = entered.lock().unwrap().take() {
                        let _ = entered.send(());
                    }
                    release.notified().await;
                    Ok(refresh_http(&calls, request))
                }
            })
        };
        let cancelled = {
            let session = session.clone();
            let http = http.clone();
            tokio::spawn(async move { session.access_token_with_http(http).await })
        };
        // The rotation is in flight and its one-use marker is already durable.
        settle(entered_rx).await.unwrap();
        assert!(storage.record.lock().unwrap().refresh_in_flight);
        // A second turn joins the same resolution and stays pending on it.
        let mut joined = Box::pin(session.access_token_with_http(http.clone()));
        assert!(futures::poll!(joined.as_mut()).is_pending());
        // Cancelling the first turn withdraws only that turn's wait.
        cancelled.abort();
        assert!(cancelled.await.unwrap_err().is_cancelled());
        release.notify_one();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), joined)
                .await
                .expect("the rotation survived the cancelled turn")
                .unwrap(),
            "new-access"
        );
        let stored = storage.record.lock().unwrap().clone();
        assert!(!stored.refresh_in_flight);
        assert_eq!(stored.access_token, "new-access");
        assert!(!session.inner.failed.load(Ordering::Acquire));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // The owner is not poisoned: a later turn still resolves from the durable record.
        assert_eq!(
            session.access_token_with_http(http.clone()).await.unwrap(),
            "new-access"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn revoking_during_a_rotation_never_publishes_the_rotated_record() {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let session = ChatGptSession::new(
            &record(),
            storage.clone(),
            directory.path().join("account.lock"),
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let release = Arc::new(tokio::sync::Notify::new());
        let http = {
            let calls = calls.clone();
            let entered = entered.clone();
            let release = release.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                let entered = entered.clone();
                let release = release.clone();
                async move {
                    if let Some(entered) = entered.lock().unwrap().take() {
                        let _ = entered.send(());
                    }
                    release.notified().await;
                    Ok(refresh_http(&calls, request))
                }
            })
        };
        let turn = {
            let session = session.clone();
            let http = http.clone();
            tokio::spawn(async move { session.access_token_with_http(http).await })
        };
        settle(entered_rx).await.unwrap();
        session.revoke();
        release.notify_one();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), turn)
                .await
                .expect("the revoked turn ends")
                .unwrap(),
            Err(ChatGptAuthError::Revoked)
        );
        let stored = storage.record.lock().unwrap().clone();
        assert!(stored.refresh_in_flight);
        assert_eq!(stored.access_token, "old-access");
        assert_eq!(storage.writes.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn ambiguous_refresh_and_durable_write_failure_never_replay_after_restart() {
        for network_failure in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let storage = storage(if network_failure { 0 } else { 2 });
            let path = directory.path().join("account.lock");
            let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let http = {
                let calls = calls.clone();
                Arc::new(move |request: oauth2::HttpRequest| {
                    let calls = calls.clone();
                    async move {
                        let response = refresh_http(&calls, request);
                        if network_failure {
                            Err(ChatGptAuthError::Network)
                        } else {
                            Ok(response)
                        }
                    }
                })
            };
            assert!(
                settle(session.access_token_with_http(http.clone()))
                    .await
                    .is_err()
            );
            assert_eq!(
                settle(session.access_token_with_http(http.clone())).await,
                Err(ChatGptAuthError::ReauthorizationRequired)
            );
            let restarted = ChatGptSession::new(&record(), storage.clone(), path).unwrap();
            assert_eq!(
                settle(restarted.access_token_with_http(http.clone())).await,
                Err(ChatGptAuthError::ReauthorizationRequired)
            );
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(storage.record.lock().unwrap().refresh_in_flight);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_operation_deadline_keeps_the_one_use_marker_and_never_replays() {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let path = directory.path().join("account.lock");
        let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                async move {
                    let response = refresh_http(&calls, request);
                    tokio::time::sleep(Duration::from_secs(31)).await;
                    Ok(response)
                }
            })
        };
        assert_eq!(
            settle(session.access_token_with_http(http.clone())).await,
            Err(ChatGptAuthError::Network)
        );
        assert!(storage.record.lock().unwrap().refresh_in_flight);
        let restarted = ChatGptSession::new(&record(), storage, path).unwrap();
        assert_eq!(
            settle(restarted.access_token_with_http(http.clone())).await,
            Err(ChatGptAuthError::ReauthorizationRequired)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn cancelling_lock_wait_leaves_no_worker_or_lock_and_earliest_refresh_is_honored() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("account.lock");
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        fs4::FileExt::try_lock(&holder).unwrap();
        let storage = storage(0);
        storage.record.lock().unwrap().expires_at = now() + 20;
        storage.record.lock().unwrap().earliest_refresh_at = Some(now() + 10);
        let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                async move { Ok(refresh_http(&calls, request)) }
            })
        };
        assert!(
            tokio::time::timeout(
                Duration::from_millis(30),
                session.access_token_with_http(http.clone())
            )
            .await
            .is_err()
        );
        assert_eq!(storage.reads.load(Ordering::SeqCst), 0);
        drop(holder);
        // The cancelled turn left neither a worker holding the account lock nor a durable read.
        drop(wait_for_free_lock(&path).await);
        // Nothing may touch the account while no turn waits: several poll intervals must pass
        // without a durable read or a refresh.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(storage.reads.load(Ordering::SeqCst), 0);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(storage.writes.load(Ordering::SeqCst), 0);
        assert_eq!(
            session.access_token_with_http(http.clone()).await.unwrap(),
            "old-access"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(storage.reads.load(Ordering::SeqCst), 1);
        session.revoke();
        assert_eq!(
            session.access_token_with_http(http.clone()).await,
            Err(ChatGptAuthError::Revoked)
        );
    }

    #[tokio::test]
    async fn cancelling_the_last_turn_before_the_commit_point_starts_no_rotation() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("account.lock");
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (gate_tx, gate_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let storage = Arc::new(GatedStorage {
            inner: Storage {
                record: Mutex::new(record()),
                reads: AtomicUsize::new(0),
                writes: AtomicUsize::new(0),
                fail_write: 0,
            },
            entered: Mutex::new(Some(entered_tx)),
            gate: Mutex::new(Some(gate_rx)),
        });
        let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                async move { Ok(refresh_http(&calls, request)) }
            })
        };
        let turn = {
            let session = session.clone();
            let http = http.clone();
            tokio::spawn(async move { session.access_token_with_http(http).await })
        };
        // The resolution holds the account lock and is parked inside the durable read, so the
        // rotation is not committed yet.
        settle(entered_rx).await.unwrap();
        turn.abort();
        assert!(turn.await.unwrap_err().is_cancelled());
        gate_tx.send(()).unwrap();
        // It must end without a one-use marker, a refresh or any durable write.
        drop(wait_for_free_lock(&path).await);
        assert_eq!(storage.inner.writes.load(Ordering::SeqCst), 0);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let stored = storage.inner.record.lock().unwrap().clone();
        assert!(!stored.refresh_in_flight);
        assert_eq!(stored.access_token, "old-access");
        // A later turn still resolves with its own strict read and rotation.
        assert_eq!(
            settle(session.access_token_with_http(http.clone()))
                .await
                .unwrap(),
            "new-access"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(storage.inner.writes.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn credential_storage_io_keeps_the_async_executor_running() {
        let directory = tempfile::tempdir().unwrap();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (gate_tx, gate_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let storage = Arc::new(GatedStorage {
            inner: Storage {
                record: Mutex::new(record()),
                reads: AtomicUsize::new(0),
                writes: AtomicUsize::new(0),
                fail_write: 0,
            },
            entered: Mutex::new(Some(entered_tx)),
            gate: Mutex::new(Some(gate_rx)),
        });
        let session = ChatGptSession::new(
            &record(),
            storage.clone(),
            directory.path().join("account.lock"),
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                async move { Ok(refresh_http(&calls, request)) }
            })
        };
        let turn = {
            let session = session.clone();
            let http = http.clone();
            tokio::spawn(async move { session.access_token_with_http(http).await })
        };
        // The durable read is parked; the only executor thread must still run other work.
        settle(entered_rx).await.unwrap();
        let (probe_tx, probe_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _ = probe_tx.send(());
        });
        tokio::time::timeout(Duration::from_secs(5), probe_rx)
            .await
            .expect("async executor stalled while protected credential storage blocked")
            .unwrap();
        assert!(!turn.is_finished());
        gate_tx.send(()).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), turn)
                .await
                .expect("the turn ends once protected storage answers")
                .unwrap()
                .unwrap(),
            "new-access"
        );
        assert_eq!(storage.inner.reads.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn account_lock_polling_keeps_the_async_executor_running() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("account.lock");
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        fs4::FileExt::try_lock(&holder).unwrap();
        let storage = storage(0);
        storage.record.lock().unwrap().expires_at = now() + 3600;
        let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                async move { Ok(refresh_http(&calls, request)) }
            })
        };
        let turn = {
            let session = session.clone();
            let http = http.clone();
            tokio::spawn(async move { session.access_token_with_http(http).await })
        };
        while session.inner.inflight.lock().unwrap().is_none() {
            tokio::task::yield_now().await;
        }
        // The resolution is polling a contended lock; the only executor thread must keep running.
        for _ in 0..2 {
            let (probe_tx, probe_rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                let _ = probe_tx.send(());
            });
            tokio::time::timeout(Duration::from_secs(5), probe_rx)
                .await
                .expect("async executor stalled while polling the account lock")
                .unwrap();
        }
        assert!(!turn.is_finished());
        assert_eq!(storage.reads.load(Ordering::SeqCst), 0);
        drop(holder);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), turn)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            "old-access"
        );
        assert_eq!(storage.reads.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
