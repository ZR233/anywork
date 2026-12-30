use super::ChatGptAccountInfo;
use super::{
    CHATGPT_ISSUER, CHATGPT_RESOURCE, ChatGptAuthError, TokenResponse, exchange, now, oauth_client,
    validate_issued_client_id,
};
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

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ChatGptCredentialState {
    PendingVerification,
    Connected,
    ReauthorizationRequired,
    /// Durable inference/refresh fence; only the sign-out worker can use the refresh token.
    SigningOut,
    /// Local sign-out without remote confirmation (also the conservative legacy interpretation).
    SignedOut,
    SignedOutRemoteConfirmed,
}

impl ChatGptCredentialState {
    /// Terminal state corresponding to an already completed sign-out.
    pub fn signed_out(result: ChatGptSignOut) -> Self {
        match result {
            ChatGptSignOut::LocalOnly => Self::SignedOut,
            ChatGptSignOut::RemoteConfirmed => Self::SignedOutRemoteConfirmed,
        }
    }

    pub fn sign_out_result(self) -> Option<ChatGptSignOut> {
        match self {
            Self::SignedOut => Some(ChatGptSignOut::LocalOnly),
            Self::SignedOutRemoteConfirmed => Some(ChatGptSignOut::RemoteConfirmed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatGptSignOut {
    RemoteConfirmed,
    LocalOnly,
}

/// A protected registration/session payload, never a settings/document/wire value.
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatGptCredentialRecord {
    pub schema_version: u32,
    pub credential_generation: String,
    pub issued_client_id: String,
    pub account: Option<ChatGptAccountInfo>,
    pub state: ChatGptCredentialState,
    pub ext_agent_host_id: String,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    pub expires_at: Option<i64>,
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
    pub fn pending(issued_client_id: String, host_id: String) -> Result<Self, ChatGptAuthError> {
        let record = Self {
            schema_version: 2,
            credential_generation: oauth2::CsrfToken::new_random().secret().clone(),
            issued_client_id,
            account: None,
            state: ChatGptCredentialState::PendingVerification,
            ext_agent_host_id: host_id,
            access_token: None,
            refresh_token: None,
            id_token: None,
            expires_at: None,
            earliest_refresh_at: None,
            refresh_in_flight: false,
        };
        record.validate()?;
        Ok(record)
    }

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
        let expires = response
            .expires_in()
            .filter(|expiry| expiry.as_secs() > 0)
            .map(|expiry| expiry.as_secs());
        let refresh_token = response
            .refresh_token()
            .filter(|token| !token.secret().is_empty())
            .map(|token| token.secret().clone());
        let expires_at = expires
            .map(|expires| {
                saved_at
                    .checked_add(
                        i64::try_from(expires).map_err(|_| ChatGptAuthError::InvalidIdentity)?,
                    )
                    .ok_or(ChatGptAuthError::InvalidIdentity)
            })
            .transpose()?;
        let mut record = Self {
            schema_version: 2,
            // Cryptographically random, opaque local ownership generation; not the OAuth client ID.
            credential_generation: oauth2::CsrfToken::new_random().secret().clone(),
            issued_client_id: account.issued_client_id.clone(),
            account: Some(account),
            state: ChatGptCredentialState::Connected,
            ext_agent_host_id: host_id,
            access_token: Some(response.access_token().secret().clone()),
            refresh_token,
            id_token: Some(id_token),
            expires_at,
            earliest_refresh_at: response.extra_fields().earliest_refresh_at,
            refresh_in_flight: false,
        };
        if record
            .access_token
            .as_ref()
            .is_none_or(|token| token.is_empty())
            || record.expires_at.is_none()
        {
            record.clear_session(ChatGptCredentialState::ReauthorizationRequired, true);
        }
        record.validate()?;
        Ok(record)
    }

    pub fn validate(&self) -> Result<(), ChatGptAuthError> {
        validate_issued_client_id(&self.issued_client_id)?;
        if self.schema_version != 2
            || self.credential_generation.is_empty()
            || !self.ext_agent_host_id.starts_with("urn:uuid:")
            || self.account.as_ref().is_some_and(|account| {
                account.issuer != CHATGPT_ISSUER
                    || account.subject.trim().is_empty()
                    || account.issued_client_id != self.issued_client_id
            })
            || [&self.access_token, &self.refresh_token, &self.id_token]
                .into_iter()
                .flatten()
                .any(|token| token.is_empty())
        {
            return Err(ChatGptAuthError::InvalidIdentity);
        }
        match self.state {
            ChatGptCredentialState::PendingVerification
                if self.account.is_none()
                    && self.access_token.is_none()
                    && self.refresh_token.is_none()
                    && self.id_token.is_none()
                    && self.expires_at.is_none()
                    && !self.refresh_in_flight => {}
            ChatGptCredentialState::Connected | ChatGptCredentialState::SigningOut
                if self.account.is_some()
                    && self.access_token.is_some()
                    && self.id_token.is_some()
                    && self.expires_at.is_some() => {}
            ChatGptCredentialState::ReauthorizationRequired
            | ChatGptCredentialState::SigningOut
                if self.account.is_some()
                    && self.access_token.is_none()
                    && self.refresh_token.is_none()
                    && self.expires_at.is_none()
                    && !self.refresh_in_flight => {}
            ChatGptCredentialState::SignedOut
            | ChatGptCredentialState::SignedOutRemoteConfirmed
                if self.account.is_some()
                    && self.access_token.is_none()
                    && self.refresh_token.is_none()
                    && self.id_token.is_none()
                    && self.expires_at.is_none()
                    && !self.refresh_in_flight => {}
            _ => return Err(ChatGptAuthError::InvalidIdentity),
        }
        Ok(())
    }

    /// A host reopening an interrupted sign-out may choose to end it without remote
    /// confirmation. The host must hold the account lock and durably commit the result.
    pub fn end_interrupted_sign_out(&mut self) -> Result<(), ChatGptAuthError> {
        self.validate()?;
        if self.state != ChatGptCredentialState::SigningOut {
            return Err(ChatGptAuthError::InvalidIdentity);
        }
        self.finish_sign_out(ChatGptSignOut::LocalOnly);
        Ok(())
    }

    /// Strip signing-out secrets from a read-only projection without claiming completion.
    pub fn redact_signing_out(&mut self) {
        if self.state == ChatGptCredentialState::SigningOut {
            self.clear_session(ChatGptCredentialState::SigningOut, false);
        }
    }

    fn finish_sign_out(&mut self, result: ChatGptSignOut) {
        self.clear_session(ChatGptCredentialState::signed_out(result), false);
    }

    fn clear_session(&mut self, state: ChatGptCredentialState, retain_id_hint: bool) {
        self.state = state;
        self.access_token = None;
        self.refresh_token = None;
        if !retain_id_hint {
            self.id_token = None;
        }
        self.expires_at = None;
        self.earliest_refresh_at = None;
        self.refresh_in_flight = false;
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
    config_error: AtomicBool,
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
            ResolutionOutcome::Token(_) if self.owner.revoked.load(Ordering::Acquire) => {
                Err(ChatGptAuthError::Revoked)
            }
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
                registration: record.credential_generation.clone(),
                identity: record
                    .account
                    .clone()
                    .ok_or(ChatGptAuthError::InvalidIdentity)?,
                storage,
                lock_path,
                inflight: Mutex::new(None),
                revoked: AtomicBool::new(false),
                failed: AtomicBool::new(false),
                config_error: AtomicBool::new(false),
            }),
        })
    }

    /// Local-only invalidation for sessions replaced by another owner. Late refreshes
    /// from this owner must not publish, but no remote revocation is attempted here.
    pub fn revoke_local(&self) {
        self.inner.revoked.store(true, Ordering::Release);
    }

    /// Fence this owner and run the durable sign-out even if the caller stops waiting.
    /// Other owners serialize refresh, sign-out and replacement on the same file lock.
    pub async fn sign_out(&self) -> Result<ChatGptSignOut, ChatGptAuthError> {
        self.sign_out_with_http(Arc::new(exchange)).await
    }

    async fn sign_out_with_http<F, Fut>(
        &self,
        http: Arc<F>,
    ) -> Result<ChatGptSignOut, ChatGptAuthError>
    where
        F: Fn(oauth2::HttpRequest) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<oauth2::HttpResponse, ChatGptAuthError>>
            + Send
            + 'static,
    {
        self.inner.revoked.store(true, Ordering::Release);
        let owner = self.inner.clone();
        tokio::spawn(async move {
            let resolution = Arc::new(Resolution::new());
            resolution.waiters.store(1, Ordering::SeqCst);
            let lock =
                Arc::new(acquire_lock(&owner, &resolution).await.map_err(
                    |outcome| match outcome {
                        ResolutionOutcome::Failed(error) => error,
                        _ => ChatGptAuthError::Storage,
                    },
                )?);
            let mut record = blocking_io(&lock, {
                let storage = owner.storage.clone();
                move || storage.load()
            })
            .await??;
            record.validate()?;
            if record.credential_generation != owner.registration
                || record
                    .account
                    .as_ref()
                    .is_none_or(|account| !account.same_registration(&owner.identity))
            {
                return Err(ChatGptAuthError::Revoked);
            }
            if let Some(result) = record.state.sign_out_result() {
                return Ok(result);
            }
            // The lock is also the settlement boundary for a dispatched refresh: a known
            // replacement has been persisted; an unknown result still has its marker.
            if record.state != ChatGptCredentialState::SigningOut {
                record.state = ChatGptCredentialState::SigningOut;
                record.validate()?;
                persist_and_read(&lock, &owner, record.clone()).await?;
            }

            let result = match (record.refresh_in_flight, record.refresh_token.as_deref()) {
                (false, Some(token)) => revoke_remote(http, &record.issued_client_id, token).await,
                // Never repeat a one-use refresh or claim revocation using a stale token.
                _ => ChatGptSignOut::LocalOnly,
            };
            record.finish_sign_out(result);
            persist_and_read(&lock, &owner, record).await?;
            Ok(result)
        })
        .await
        .map_err(|_| ChatGptAuthError::Storage)?
    }

    pub fn validate_account_resource(
        _account: &ChatGptAccountInfo,
        base_url: &str,
    ) -> Result<(), ChatGptAuthError> {
        if base_url != CHATGPT_RESOURCE {
            return Err(ChatGptAuthError::UnsupportedResource);
        }
        Ok(())
    }

    pub fn validate_resource(&self, base_url: &str) -> Result<(), ChatGptAuthError> {
        Self::validate_account_resource(&self.inner.identity, base_url)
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
        if self.inner.revoked.load(Ordering::Acquire) {
            return Err(ChatGptAuthError::Revoked);
        }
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
                let outcome = resolve_locked(&slot.owner, &slot.resolution, http.clone()).await;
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

async fn revoke_remote<F, Fut>(http: Arc<F>, client_id: &str, token: &str) -> ChatGptSignOut
where
    F: Fn(oauth2::HttpRequest) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<oauth2::HttpResponse, ChatGptAuthError>>
        + Send
        + 'static,
{
    let operation = async {
        validate_issued_client_id(client_id)?;
        let mut discovery_response = None;
        for attempt in 0..3 {
            let discovery = oauth2::http::Request::builder()
                .method("GET")
                .uri("https://auth.openai.com/.well-known/openid-configuration")
                .body(Vec::new())
                .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
            match (http.as_ref())(discovery).await {
                Ok(response) if response.status() == oauth2::http::StatusCode::OK => {
                    discovery_response = Some(response);
                    break;
                }
                Ok(response) if !response.status().is_server_error() => {
                    return Err(ChatGptAuthError::Network);
                }
                _ if attempt == 2 => return Err(ChatGptAuthError::Network),
                _ => tokio::time::sleep(Duration::from_millis(100 * (1 << attempt))).await,
            }
        }
        let response = discovery_response.ok_or(ChatGptAuthError::Network)?;
        let metadata: serde_json::Value = serde_json::from_slice(response.body())
            .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
        if metadata.get("issuer").and_then(|v| v.as_str()) != Some(CHATGPT_ISSUER) {
            return Err(ChatGptAuthError::InvalidIdentity);
        }
        let endpoint = metadata
            .get("revocation_endpoint")
            .and_then(|v| v.as_str())
            .and_then(|value| url::Url::parse(value).ok())
            .filter(|url| {
                url.scheme() == "https"
                    && url.host_str() == Some("auth.openai.com")
                    && url.port_or_known_default() == Some(443)
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none()
            })
            .ok_or(ChatGptAuthError::InvalidIdentity)?;
        let client = oauth_client(client_id).set_revocation_url(
            oauth2::RevocationUrl::new(endpoint.into())
                .map_err(|_| ChatGptAuthError::InvalidIdentity)?,
        );
        let revoke_client = http.clone();
        let checked_http = move |request| {
            let revoke_client = revoke_client.clone();
            async move {
                let response = (revoke_client.as_ref())(request).await?;
                if response.status().is_server_error() {
                    Err(ChatGptAuthError::Network)
                } else if response.status().is_success()
                    && (response.status() != oauth2::http::StatusCode::OK
                        || !response.body().is_empty())
                {
                    // oauth2 treats revocation as status-only. SIWC confirms with an empty 200.
                    Err(ChatGptAuthError::InvalidIdentity)
                } else {
                    Ok(response)
                }
            }
        };
        for attempt in 0..3 {
            let result = client
                .revoke_token(oauth2::StandardRevocableToken::RefreshToken(
                    oauth2::RefreshToken::new(token.to_owned()),
                ))
                .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
            match result.request_async(&checked_http).await {
                Ok(()) => return Ok(()),
                Err(oauth2::RequestTokenError::Request(
                    ChatGptAuthError::Network | ChatGptAuthError::RequestNotSent,
                )) if attempt < 2 => {
                    tokio::time::sleep(Duration::from_millis(100 * (1 << attempt))).await;
                }
                Err(_) => return Err(ChatGptAuthError::Network),
            }
        }
        Err(ChatGptAuthError::Network)
    };
    if super::within_operation_limit(operation).await.is_ok() {
        ChatGptSignOut::RemoteConfirmed
    } else {
        ChatGptSignOut::LocalOnly
    }
}

async fn resolve_locked<F, Fut>(
    owner: &Arc<SessionInner>,
    resolution: &Arc<Resolution>,
    http: Arc<F>,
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
    if owner.config_error.load(Ordering::Acquire) {
        return ResolutionOutcome::Failed(ChatGptAuthError::InvalidClient);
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
        move || {
            let mut record = storage.load()?;
            record.validate()?;
            // Never pass the revoke worker's retained tokens into the lease path.
            record.redact_signing_out();
            Ok(record)
        }
    })
    .await
    {
        Ok(Ok(record)) => record,
        Ok(Err(error)) | Err(error) => return ResolutionOutcome::Failed(error),
    };
    if record.credential_generation != owner.registration
        || record
            .account
            .as_ref()
            .is_none_or(|account| !account.same_registration(&owner.identity))
        || owner.revoked.load(Ordering::Acquire)
    {
        return ResolutionOutcome::Failed(ChatGptAuthError::Revoked);
    }
    if record.state == ChatGptCredentialState::SigningOut
        || record.state.sign_out_result().is_some()
    {
        return ResolutionOutcome::Failed(ChatGptAuthError::Revoked);
    }
    if record.refresh_in_flight || record.state != ChatGptCredentialState::Connected {
        return ResolutionOutcome::Failed(ChatGptAuthError::ReauthorizationRequired);
    }
    if !record
        .account
        .as_ref()
        .is_some_and(ChatGptAccountInfo::plan_usage_enabled)
    {
        return ResolutionOutcome::Failed(ChatGptAuthError::MissingPlanPermission);
    }
    let time = now();
    let expires_at = record.expires_at.expect("validated connected record");
    if record.refresh_token.is_none() && expires_at > time {
        return ResolutionOutcome::Token(record.access_token.expect("validated connected record"));
    }
    if expires_at > time + 60
        || record
            .earliest_refresh_at
            .is_some_and(|earliest| time < earliest && expires_at > time)
    {
        return ResolutionOutcome::Token(record.access_token.expect("validated connected record"));
    }
    if record
        .earliest_refresh_at
        .is_some_and(|earliest| time < earliest)
    {
        return ResolutionOutcome::Failed(ChatGptAuthError::Expired);
    }
    if record.refresh_token.is_none() {
        record.clear_session(ChatGptCredentialState::ReauthorizationRequired, true);
        if let Err(error) = persist_and_read(&account_lock, owner, record).await {
            return ResolutionOutcome::Failed(error);
        }
        return ResolutionOutcome::Failed(ChatGptAuthError::ReauthorizationRequired);
    }
    // Commit point. From here on the rotation must finish or leave the durable one-use
    // marker behind, so no caller can still withdraw it.
    if owner.abandon_if_unobserved(resolution) {
        return ResolutionOutcome::Abandoned;
    }
    if owner.revoked.load(Ordering::Acquire) {
        return ResolutionOutcome::Failed(ChatGptAuthError::Revoked);
    }
    record.refresh_in_flight = true;
    if let Err(error) = persist_and_read(&account_lock, owner, record.clone()).await {
        return ResolutionOutcome::Failed(error);
    }
    if owner.revoked.load(Ordering::Acquire) {
        // The request is provably unsent. Keep the old refresh available for revocation.
        record.refresh_in_flight = false;
        if let Err(error) = persist_and_read(&account_lock, owner, record).await {
            return ResolutionOutcome::Failed(error);
        }
        return ResolutionOutcome::Failed(ChatGptAuthError::Revoked);
    }
    // Cancellation after this point also leaves the durable one-use marker intact.
    owner.failed.store(true, Ordering::Release);
    let mut next = match super::within_operation_limit(async {
        let client = oauth_client(&record.issued_client_id);
        let refresh_token =
            oauth2::RefreshToken::new(record.refresh_token.clone().expect("checked refresh token"));
        let grant = client
            .exchange_refresh_token(&refresh_token)
            .add_extra_param("resource", CHATGPT_RESOURCE);
        let refresh_client = http.clone();
        let checked_http = move |request| {
            let refresh_client = refresh_client.clone();
            async move {
                let response = (refresh_client.as_ref())(request).await?;
                if response.status().is_server_error() || response.status().as_u16() == 429 {
                    return Err(ChatGptAuthError::Network);
                }
                Ok(response)
            }
        };
        let response = grant
            .request_async(&checked_http)
            .await
            .map_err(|error| match error {
                oauth2::RequestTokenError::ServerResponse(error) => match error.error().as_ref() {
                    "invalid_grant"
                    | "invalid_refresh_token"
                    | "token_expired"
                    | "refresh_token_expired"
                    | "refresh_token_invalidated"
                    | "refresh_token_reused" => ChatGptAuthError::ReauthorizationRequired,
                    "invalid_client" => ChatGptAuthError::InvalidClient,
                    _ => ChatGptAuthError::Network,
                },
                oauth2::RequestTokenError::Request(ChatGptAuthError::RequestNotSent) => {
                    ChatGptAuthError::RequestNotSent
                }
                _ => ChatGptAuthError::Network,
            })?;
        // A refresh ID token, if present, must still validate against the selected registration.
        // Ordinary refreshes may omit it. Never replace a retained token with unverified bytes.
        let retained_id_token = if let Some(id_token) = &response.extra_fields().id_token {
            let metadata = openidconnect::core::CoreProviderMetadata::discover_async(
                openidconnect::IssuerUrl::new(CHATGPT_ISSUER.into())
                    .map_err(|_| ChatGptAuthError::InvalidIdentity)?,
                http.as_ref(),
            )
            .await
            .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
            let client = openidconnect::core::CoreClient::from_provider_metadata(
                metadata,
                openidconnect::ClientId::new(record.issued_client_id.clone()),
                None,
            );
            // OIDC refresh responses need not repeat the original authorization nonce.
            let verifier = client.id_token_verifier();
            let claims = id_token
                .claims(&verifier, |_: Option<&openidconnect::Nonce>| Ok(()))
                .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
            if Some(claims.subject().as_str())
                != record
                    .account
                    .as_ref()
                    .map(|account| account.subject.as_str())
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
            record.id_token.clone().expect("validated connected record")
        };
        let mut account = record.account.clone().expect("validated connected record");
        if let Some(scopes) = response.scopes() {
            account.granted_scopes = scopes
                .iter()
                .map(|scope| scope.as_str().to_owned())
                .collect();
        }
        ChatGptCredentialRecord::from_response(
            account,
            record.ext_agent_host_id.clone(),
            retained_id_token,
            response,
            now(),
        )
    })
    .await
    {
        Ok(next) => next,
        Err(error) => {
            match error {
                ChatGptAuthError::ReauthorizationRequired => {
                    record.clear_session(ChatGptCredentialState::ReauthorizationRequired, false);
                    if let Err(error) = persist_and_read(&account_lock, owner, record).await {
                        return ResolutionOutcome::Failed(error);
                    }
                    owner.failed.store(false, Ordering::Release);
                }
                ChatGptAuthError::InvalidClient => {
                    record.refresh_in_flight = false;
                    if let Err(error) = persist_and_read(&account_lock, owner, record).await {
                        return ResolutionOutcome::Failed(error);
                    }
                    owner.config_error.store(true, Ordering::Release);
                    owner.failed.store(false, Ordering::Release);
                }
                ChatGptAuthError::RequestNotSent => {
                    record.refresh_in_flight = false;
                    if let Err(error) = persist_and_read(&account_lock, owner, record).await {
                        return ResolutionOutcome::Failed(error);
                    }
                    owner.failed.store(false, Ordering::Release);
                }
                _ => {}
            }
            return ResolutionOutcome::Failed(error);
        }
    };
    next.credential_generation = owner.registration.clone();
    // The rotation has already happened remotely. Persist it while we still own this
    // generation, even when sign-out has fenced publication and is waiting on the lock.
    if let Err(error) = persist_and_read(&account_lock, owner, next.clone()).await {
        return ResolutionOutcome::Failed(error);
    }
    owner.failed.store(false, Ordering::Release);
    if owner.revoked.load(Ordering::Acquire) {
        return ResolutionOutcome::Failed(ChatGptAuthError::Revoked);
    }
    if next.state != ChatGptCredentialState::Connected {
        return ResolutionOutcome::Failed(ChatGptAuthError::ReauthorizationRequired);
    }
    if !next
        .account
        .as_ref()
        .is_some_and(ChatGptAccountInfo::plan_usage_enabled)
    {
        return ResolutionOutcome::Failed(ChatGptAuthError::MissingPlanPermission);
    }
    ResolutionOutcome::Token(next.access_token.expect("validated connected record"))
}

async fn persist_and_read(
    lock: &Arc<std::fs::File>,
    owner: &Arc<SessionInner>,
    record: ChatGptCredentialRecord,
) -> Result<(), ChatGptAuthError> {
    blocking_io(lock, {
        let storage = owner.storage.clone();
        let expected = owner.registration.clone();
        move || {
            storage.persist(&expected, &record)?;
            if storage.load()? != record {
                return Err(ChatGptAuthError::Storage);
            }
            Ok(())
        }
    })
    .await?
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
        None
    }

    fn token<'a>(&'a self, resource: &'a str) -> pl_protocol::credential::TokenFuture<'a> {
        Box::pin(async move {
            self.validate_resource(resource)
                .map_err(|error| pl_protocol::PureError::ConfigError(error.to_string()))?;
            self.access_token().await.map_err(credential_error)
        })
    }
}

fn credential_error(error: ChatGptAuthError) -> pl_protocol::PureError {
    match error {
        ChatGptAuthError::Network | ChatGptAuthError::RequestNotSent => {
            pl_protocol::PureError::HttpError(error.to_string())
        }
        _ => pl_protocol::PureError::ConfigError(error.to_string()),
    }
}

#[cfg(test)]
mod tests;
