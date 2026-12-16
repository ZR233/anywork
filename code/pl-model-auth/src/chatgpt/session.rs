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
struct SlotGuard {
    owner: Arc<SessionInner>,
    resolution: Arc<Resolution>,
    published: bool,
}

impl SlotGuard {
    fn finish(&mut self, outcome: ResolutionOutcome) {
        // Release the slot before publishing: requests that arrive afterwards must strictly
        // re-read instead of reusing this resolution's result.
        self.owner.release(&self.resolution);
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

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if !self.published {
            self.owner.release(&self.resolution);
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
            // Install cleanup before spawning: runtime shutdown may drop the task
            // without ever polling its future.
            let mut slot = SlotGuard {
                owner: self.inner.clone(),
                resolution,
                published: false,
            };
            tokio::spawn(async move {
                let outcome = resolve_locked(&slot.owner, &slot.resolution, &*http).await;
                slot.finish(outcome);
            });
        }
        let token = waiter.wait().await;
        drop(waiter);
        if self.inner.revoked.load(Ordering::Acquire) {
            return Err(ChatGptAuthError::Revoked);
        }
        token
    }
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
    let account_lock = match acquire_lock(owner, resolution).await {
        Ok(lock) => Arc::new(lock),
        Err(outcome) => return outcome,
    };
    if owner.abandon_if_unobserved(resolution) {
        return ResolutionOutcome::Abandoned;
    }
    let mut record = match blocking_io(&account_lock, {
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
    if let Err(error) = blocking_io(&account_lock, {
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
    if let Err(error) = blocking_io(&account_lock, {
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

/// Runtime shutdown can drop the async owner while a blocking operation is still
/// running. Keep the file locked in both places until the storage call settles.
async fn blocking_io<T, W>(
    account_lock: &Arc<std::fs::File>,
    work: W,
) -> Result<T, ChatGptAuthError>
where
    T: Send + 'static,
    W: FnOnce() -> T + Send + 'static,
{
    let lock = account_lock.clone();
    tokio::task::spawn_blocking(move || {
        let _guard = lock;
        work()
    })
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
mod tests;
