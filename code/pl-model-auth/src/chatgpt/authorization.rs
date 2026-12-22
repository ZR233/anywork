use super::ChatGptAccountInfo;
use super::{
    CHATGPT_ISSUER, CHATGPT_RESOURCE, ChatGptAuthError, DYNAMIC_CLIENT_ID, exchange, now,
    oauth_client, session::ChatGptCredentialRecord,
};
use oauth2::TokenResponse as _;
use oauth2::{
    AuthorizationCode, CsrfToken, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope,
};
use openidconnect::{AccessTokenHash, ClientId, IssuerUrl, Nonce};
use std::collections::BTreeMap;
use tokio::net::TcpListener;
use url::Url;

/// An unattended browser must not keep a loopback listener alive indefinitely.
const AUTHORIZATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// A saved registration, which may not yet have a verified subject.
/// The retained ID token is a secret and must never be logged.
#[derive(Clone)]
pub struct ChatGptRegistrationHint {
    pub issued_client_id: String,
    pub account: Option<ChatGptAccountInfo>,
    pub id_token_hint: Option<String>,
    /// Set only for an explicit user request to enable previously declined plan usage.
    pub request_plan_consent: bool,
}

impl std::fmt::Debug for ChatGptRegistrationHint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChatGptRegistrationHint(<redacted>)")
    }
}

pub(super) fn valid_client_id(id: &str) -> bool {
    !id.is_empty() && id == id.trim() && id != DYNAMIC_CLIENT_ID
}

/// One pending authorization owns its loopback socket and one-use PKCE material.
/// Dropping the future/socket cancels all IO; no worker is detached by this layer.
pub struct ChatGptAuthorization {
    listener: TcpListener,
    url: Url,
    redirect: RedirectUrl,
    state: CsrfToken,
    nonce: Nonce,
    verifier: PkceCodeVerifier,
    host_id: String,
    previous: Option<ChatGptRegistrationHint>,
    deadline: tokio::time::Instant,
}

impl std::fmt::Debug for ChatGptAuthorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChatGptAuthorization(<redacted>)")
    }
}

impl ChatGptAuthorization {
    pub async fn prepare(
        host_id: String,
        previous: Option<ChatGptRegistrationHint>,
    ) -> Result<Self, ChatGptAuthError> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| ChatGptAuthError::Network)?;
        Self::with_listener(host_id, previous, listener)
    }

    fn with_listener(
        host_id: String,
        previous: Option<ChatGptRegistrationHint>,
        listener: TcpListener,
    ) -> Result<Self, ChatGptAuthError> {
        if !host_id.starts_with("urn:uuid:")
            || previous.as_ref().is_some_and(|info| {
                !valid_client_id(&info.issued_client_id)
                    || (info.id_token_hint.is_some() && info.account.is_none())
                    || info.account.as_ref().is_some_and(|account| {
                        account.issuer != CHATGPT_ISSUER
                            || account.subject.trim().is_empty()
                            || account.issued_client_id != info.issued_client_id
                    })
            })
        {
            return Err(ChatGptAuthError::InvalidIdentity);
        }
        let port = listener
            .local_addr()
            .map_err(|_| ChatGptAuthError::Network)?
            .port();
        let redirect = RedirectUrl::new(format!("http://127.0.0.1:{port}/auth/callback"))
            .map_err(|_| ChatGptAuthError::InvalidCallback)?;
        let client_id = previous
            .as_ref()
            .map(|registration| registration.issued_client_id.as_str())
            .unwrap_or(DYNAMIC_CLIENT_ID);
        let client = oauth_client(client_id).set_redirect_uri(redirect.clone());
        let nonce = Nonce::new_random();
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut authorization = client
            .authorize_url(CsrfToken::new_random)
            .set_pkce_challenge(challenge)
            .add_extra_param("nonce", nonce.secret())
            .add_extra_param("resource", CHATGPT_RESOURCE)
            .add_extra_param("ext_agent_host_id", &host_id);
        for scope in [
            "openid",
            "profile",
            "email",
            "offline_access",
            "resource.invoke",
            super::DIRECT_SCOPE,
        ] {
            authorization = authorization.add_scope(Scope::new(scope.into()));
        }
        if let Some(previous) = &previous {
            if let Some(id_token) = &previous.id_token_hint {
                authorization = authorization.add_extra_param("id_token_hint", id_token);
            }
            if let Some(email) = previous
                .account
                .as_ref()
                .and_then(|account| account.email.as_ref())
            {
                authorization = authorization.add_extra_param("login_hint", email);
            }
            if previous.request_plan_consent {
                authorization = authorization.add_extra_param("prompt", "consent");
            }
        } else {
            authorization = authorization.add_extra_param("agent_name_hint", "anywork");
        }
        let (url, state) = authorization.url();
        Ok(Self {
            listener,
            url,
            redirect,
            state,
            nonce,
            verifier,
            host_id,
            previous,
            deadline: tokio::time::Instant::now() + AUTHORIZATION_TIMEOUT,
        })
    }

    /// Only this explicitly requested projection may expose the browser URL.
    pub fn authorization_url(&self) -> &str {
        self.url.as_str()
    }

    /// Persist the issued ID as a pending registration before consuming the code.
    /// A persistence failure aborts the exchange; this callback must not activate it.
    pub async fn finish_with_progress(
        self,
        save_pending: impl FnOnce(&str) -> Result<(), ChatGptAuthError> + Send,
        exchanging: impl FnOnce() + Send,
    ) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
        self.finish_with_http(save_pending, exchanging, &exchange)
            .await
    }

    async fn finish_with_http<F, Fut>(
        self,
        save_pending: impl FnOnce(&str) -> Result<(), ChatGptAuthError> + Send,
        exchanging: impl FnOnce() + Send,
        http: &F,
    ) -> Result<ChatGptCredentialRecord, ChatGptAuthError>
    where
        F: Fn(oauth2::HttpRequest) -> Fut + Sync,
        Fut: std::future::Future<Output = Result<oauth2::HttpResponse, ChatGptAuthError>>
            + Send
            + 'static,
    {
        // The listener belongs to this future and is dropped on cancellation or timeout.
        // Only a validated callback may advance to the exchange.
        if tokio::time::Instant::now() >= self.deadline {
            return Err(ChatGptAuthError::Expired);
        }
        let (code, client_id) = tokio::time::timeout_at(self.deadline, self.callback())
            .await
            .map_err(|_| ChatGptAuthError::Expired)??;
        if tokio::time::Instant::now() >= self.deadline {
            return Err(ChatGptAuthError::Expired);
        }
        save_pending(&client_id)?;
        if tokio::time::Instant::now() >= self.deadline {
            return Err(ChatGptAuthError::Expired);
        }
        exchanging();
        super::within_operation_limit(async {
            // Resolve/validate discovery before consuming the one-use code.
            let metadata = openidconnect::core::CoreProviderMetadata::discover_async(
                IssuerUrl::new(CHATGPT_ISSUER.into())
                    .map_err(|_| ChatGptAuthError::InvalidIdentity)?,
                http,
            )
            .await
            .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
            let verifier = openidconnect::core::CoreClient::from_provider_metadata(
                metadata,
                ClientId::new(client_id.clone()),
                None,
            );
            // oauth2 performs the grant construction and typed token-response parsing.
            let client = oauth_client(&client_id).set_redirect_uri(self.redirect);
            let response = client
                .exchange_code(AuthorizationCode::new(code))
                .set_pkce_verifier(self.verifier)
                .add_extra_param("resource", CHATGPT_RESOURCE)
                .request_async(http)
                .await
                .map_err(|_| ChatGptAuthError::Network)?;
            let id_token = response
                .extra_fields()
                .id_token
                .as_ref()
                .ok_or(ChatGptAuthError::InvalidIdentity)?;
            let id_verifier = verifier.id_token_verifier();
            let claims = id_token
                .claims(&id_verifier, &self.nonce)
                .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
            if let Some(expected) = claims.access_token_hash() {
                let actual = AccessTokenHash::from_token(
                    response.access_token(),
                    id_token
                        .signing_alg()
                        .map_err(|_| ChatGptAuthError::InvalidIdentity)?,
                    id_token
                        .signing_key(&id_verifier)
                        .map_err(|_| ChatGptAuthError::InvalidIdentity)?,
                )
                .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
                if &actual != expected {
                    return Err(ChatGptAuthError::InvalidIdentity);
                }
            }
            if claims.subject().as_str().trim().is_empty() {
                return Err(ChatGptAuthError::InvalidIdentity);
            }
            let info = ChatGptAccountInfo {
                issuer: CHATGPT_ISSUER.into(),
                subject: claims.subject().as_str().into(),
                issued_client_id: client_id,
                email: claims
                    .email()
                    .filter(|_| claims.email_verified() == Some(true))
                    .map(|email| email.as_str().into()),
                granted_scopes: response
                    .scopes()
                    .into_iter()
                    .flatten()
                    .map(|scope| scope.as_str().to_owned())
                    .collect(),
            };
            if self
                .previous
                .as_ref()
                .and_then(|previous| previous.account.as_ref())
                .is_some_and(|previous| !previous.same_registration(&info))
            {
                return Err(ChatGptAuthError::InvalidIdentity);
            }
            ChatGptCredentialRecord::from_response(
                info,
                self.host_id,
                id_token.to_string(),
                response,
                now(),
            )
        })
        .await
    }

    async fn callback(&self) -> Result<(String, String), ChatGptAuthError> {
        loop {
            let (socket, _) = self
                .listener
                .accept()
                .await
                .map_err(|_| ChatGptAuthError::Network)?;
            let accepted = std::sync::Mutex::new(None);
            let service =
                hyper::service::service_fn(|request: hyper::Request<hyper::body::Incoming>| {
                    let result = self.parse_callback(&request);
                    let valid = result.is_some();
                    if valid {
                        *accepted.lock().unwrap_or_else(|error| error.into_inner()) = result;
                    }
                    async move {
                        Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(if valid { 200 } else { 400 })
                                .header("content-type", "text/plain; charset=utf-8")
                                .header("cache-control", "no-store")
                                .header("connection", "close")
                                .body(axum::body::Body::from(if valid {
                                    "Authorization received. You may close this window."
                                } else {
                                    "Invalid authorization callback."
                                }))
                                .expect("static callback response"),
                        )
                    }
                });
            // Hyper owns HTTP framing/limits. This connection future owns the only accepted
            // socket and is never spawned; cancellation/drop closes it synchronously.
            let mut builder = hyper::server::conn::http1::Builder::new();
            builder.keep_alive(false).max_buf_size(8192);
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                builder.serve_connection(hyper_util::rt::TokioIo::new(socket), service),
            )
            .await;
            if let Some(result) = accepted
                .into_inner()
                .unwrap_or_else(|error| error.into_inner())
            {
                return result;
            }
        }
    }

    fn parse_callback<B>(
        &self,
        request: &hyper::Request<B>,
    ) -> Option<Result<(String, String), ChatGptAuthError>> {
        if tokio::time::Instant::now() >= self.deadline
            || request.method() != hyper::Method::GET
            || request.uri().path() != "/auth/callback"
            || request.uri().scheme().is_some()
            || request.uri().authority().is_some()
        {
            return None;
        }
        let axum::extract::Query(pairs) =
            axum::extract::Query::<Vec<(String, String)>>::try_from_uri(request.uri()).ok()?;
        let mut params = BTreeMap::new();
        for (key, value) in pairs {
            if params.insert(key, value).is_some() {
                return None;
            }
        }
        // Hash comparison follows openidconnect's nonce verifier, avoiding an early-exit
        // character-by-character comparison of the random authorization binding.
        use sha2::{Digest, Sha256};
        if Sha256::digest(params.get("state")?.as_bytes())
            != Sha256::digest(self.state.secret().as_bytes())
        {
            return None;
        }
        Some(self.valid_callback(params))
    }

    fn valid_callback(
        &self,
        mut params: BTreeMap<String, String>,
    ) -> Result<(String, String), ChatGptAuthError> {
        if let Some(error) = params.remove("error") {
            return Err(if error == "access_denied" {
                ChatGptAuthError::AuthorizationDenied
            } else {
                ChatGptAuthError::InvalidCallback
            });
        }
        let callback_client = params.remove("client_id");
        let client_id = match &self.previous {
            Some(previous) => {
                if callback_client
                    .as_ref()
                    .is_some_and(|id| id != &previous.issued_client_id)
                {
                    return Err(ChatGptAuthError::InvalidIdentity);
                }
                previous.issued_client_id.clone()
            }
            None => {
                // Reject the historical public client only at the new-registration
                // boundary; it is not a valid dynamically issued SIWC client.
                const REJECTED_LEGACY_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
                callback_client
                    .filter(|id| valid_client_id(id) && id.as_str() != REJECTED_LEGACY_CLIENT_ID)
                    .ok_or(ChatGptAuthError::InvalidIdentity)?
            }
        };
        let code = params
            .remove("code")
            .filter(|code| !code.is_empty())
            .ok_or(ChatGptAuthError::InvalidCallback)?;
        Ok((code, client_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidconnect::{
        PrivateSigningKey,
        core::{CoreEdDsaPrivateSigningKey, CoreJwsSigningAlgorithm},
    };
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    // Generated exclusively for this synthetic OIDC issuer; never a user credential.
    const TEST_KEY: &str = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIP7pMOiwZ7NV0btLR8wY2WhnPmxnJ0SIQie/6DbmIE7A\n-----END PRIVATE KEY-----";

    #[tokio::test]
    async fn concurrent_authorizations_use_distinct_loopback_ports_and_bindings() {
        let host = "urn:uuid:00000000-0000-4000-8000-000000000001";
        let first = ChatGptAuthorization::prepare(host.into(), None)
            .await
            .unwrap();
        let second = ChatGptAuthorization::prepare(host.into(), None)
            .await
            .unwrap();
        let first_addr = first.listener.local_addr().unwrap();
        let second_addr = second.listener.local_addr().unwrap();
        assert!(first_addr.ip().is_loopback());
        assert_ne!(first_addr.port(), second_addr.port());

        let first_params: BTreeMap<_, _> = first.url.query_pairs().into_owned().collect();
        let second_params: BTreeMap<_, _> = second.url.query_pairs().into_owned().collect();
        for (auth, params, addr) in [
            (&first, &first_params, first_addr),
            (&second, &second_params, second_addr),
        ] {
            let redirect = format!("http://127.0.0.1:{}/auth/callback", addr.port());
            assert_eq!(auth.redirect.as_str(), redirect);
            assert_eq!(params["redirect_uri"], redirect);
            assert_eq!(params["code_challenge_method"], "S256");
            assert_eq!(params["client_id"], DYNAMIC_CLIENT_ID);
            assert_eq!(params["agent_name_hint"], "anywork");
            assert_eq!(params["ext_agent_host_id"], host);
            assert_eq!(params["resource"], CHATGPT_RESOURCE);
            assert_eq!(
                params["scope"],
                "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
            );
        }
        for field in ["state", "nonce", "code_challenge"] {
            assert_ne!(first_params[field], second_params[field], "{field}");
        }
    }

    #[tokio::test]
    async fn expired_authorization_releases_listener_without_exchange() {
        let mut authorization = ChatGptAuthorization::prepare(
            "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            None,
        )
        .await
        .unwrap();
        let address = authorization.listener.local_addr().unwrap();
        authorization.deadline = tokio::time::Instant::now() - std::time::Duration::from_secs(1);
        assert_eq!(
            authorization.finish_with_progress(|_| Ok(()), || {}).await,
            Err(ChatGptAuthError::Expired)
        );
        assert!(tokio::net::TcpStream::connect(address).await.is_err());
        let _rebound = TcpListener::bind(address).await.unwrap();
    }

    #[tokio::test]
    async fn returning_registration_reuses_hints_and_validates_callback_binding() {
        let host = "urn:uuid:00000000-0000-4000-8000-000000000001";
        let account = ChatGptAccountInfo {
            issuer: CHATGPT_ISSUER.into(),
            subject: "sub".into(),
            issued_client_id: "issued-client".into(),
            email: Some("verified@example.test".into()),
            granted_scopes: vec![super::super::DIRECT_SCOPE.into()],
        };
        let hint = ChatGptRegistrationHint {
            issued_client_id: account.issued_client_id.clone(),
            account: Some(account),
            id_token_hint: Some("secret-id-token".into()),
            request_plan_consent: false,
        };
        assert!(!format!("{hint:?}").contains("secret-id-token"));
        let auth = ChatGptAuthorization::prepare(host.into(), Some(hint))
            .await
            .unwrap();
        let params: BTreeMap<_, _> = auth.url.query_pairs().into_owned().collect();
        assert_eq!(params["client_id"], "issued-client");
        assert_eq!(params["ext_agent_host_id"], host);
        assert_eq!(params["id_token_hint"], "secret-id-token");
        assert_eq!(params["login_hint"], "verified@example.test");
        assert!(!params.contains_key("agent_name_hint"));
        assert!(!params.contains_key("prompt"));
        let request = |query: &str| {
            hyper::Request::builder()
                .uri(format!("/auth/callback?{query}"))
                .body(())
                .unwrap()
        };
        let state = &params["state"];
        assert_eq!(
            auth.parse_callback(&request(&format!("state={state}&code=abc"))),
            Some(Ok(("abc".into(), "issued-client".into())))
        );
        assert_eq!(
            auth.parse_callback(&request(&format!("state={state}&code=abc&client_id=other"))),
            Some(Err(ChatGptAuthError::InvalidIdentity))
        );
        assert_eq!(
            auth.parse_callback(&request(&format!("state={state}&error=access_denied"))),
            Some(Err(ChatGptAuthError::AuthorizationDenied))
        );
        assert!(
            auth.parse_callback(&request("state=wrong&error=access_denied"))
                .is_none()
        );
        assert!(
            auth.parse_callback(&request(&format!("state={state}&state=duplicate&code=abc")))
                .is_none()
        );
        assert!(
            auth.parse_callback(
                &hyper::Request::builder()
                    .method("POST")
                    .uri(format!("/auth/callback?state={state}&code=abc"))
                    .body(())
                    .unwrap()
            )
            .is_none()
        );
        assert!(
            auth.parse_callback(
                &hyper::Request::builder()
                    .uri(format!("/wrong?state={state}&code=abc"))
                    .body(())
                    .unwrap()
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn pending_registration_failure_prevents_code_exchange() {
        let auth = ChatGptAuthorization::prepare(
            "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            None,
        )
        .await
        .unwrap();
        let params: BTreeMap<_, _> = auth.url.query_pairs().into_owned().collect();
        let invalid = hyper::Request::builder()
            .uri(format!(
                "/auth/callback?state={}&code=abc&client_id={}",
                params["state"], DYNAMIC_CLIENT_ID
            ))
            .body(())
            .unwrap();
        assert_eq!(
            auth.parse_callback(&invalid),
            Some(Err(ChatGptAuthError::InvalidIdentity))
        );
        let mut callback = Url::parse(auth.redirect.as_str()).unwrap();
        callback
            .query_pairs_mut()
            .append_pair("state", &params["state"])
            .append_pair("code", "abc")
            .append_pair("client_id", "issued-client");
        let calls = AtomicUsize::new(0);
        let http = |_: oauth2::HttpRequest| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err::<oauth2::HttpResponse, _>(ChatGptAuthError::Network) }
        };
        let finish = auth.finish_with_http(
            |_| Err(ChatGptAuthError::Storage),
            || panic!("exchange must not start"),
            &http,
        );
        let browser = async {
            reqwest::Client::new().get(callback).send().await.unwrap();
        };
        let (result, ()) = tokio::join!(finish, browser);
        assert_eq!(result, Err(ChatGptAuthError::Storage));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn new_registration_rejects_the_legacy_public_client() {
        let auth = ChatGptAuthorization::prepare(
            "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            None,
        )
        .await
        .unwrap();
        let params: BTreeMap<_, _> = auth.url.query_pairs().into_owned().collect();
        for (client_id, expected) in [
            (
                "app_EMoamEEZ73f0CkXaXp7hrann",
                Err(ChatGptAuthError::InvalidIdentity),
            ),
            (
                "issued-client",
                Ok(("abc".to_owned(), "issued-client".to_owned())),
            ),
        ] {
            let request = hyper::Request::builder()
                .uri(format!(
                    "/auth/callback?state={}&code=abc&client_id={client_id}",
                    params["state"]
                ))
                .body(())
                .unwrap();
            assert_eq!(auth.parse_callback(&request), Some(expected));
        }
    }

    async fn signed_flow(
        case: &str,
        previous: Option<ChatGptRegistrationHint>,
    ) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
        let returning = previous.is_some();
        let authorization = ChatGptAuthorization::with_listener(
            "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            previous,
            TcpListener::bind(("127.0.0.1", 0)).await.unwrap(),
        )
        .unwrap();
        let params: BTreeMap<_, _> = authorization
            .url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        let redirect = authorization.redirect.as_str().to_owned();
        let mut callback = Url::parse(&redirect).unwrap();
        callback
            .query_pairs_mut()
            .append_pair("state", &params["state"])
            .append_pair("code", "one-use-code")
            .append_pair("client_id", "issued-client");
        if case == "client" {
            callback.set_query(None);
            callback
                .query_pairs_mut()
                .append_pair("state", &params["state"])
                .append_pair("code", "one-use-code")
                .append_pair("client_id", "changed-client");
        } else if case == "missing-client" {
            callback.set_query(None);
            callback
                .query_pairs_mut()
                .append_pair("state", &params["state"])
                .append_pair("code", "one-use-code");
        } else if case == "denied" {
            callback.set_query(None);
            callback
                .query_pairs_mut()
                .append_pair("state", &params["state"])
                .append_pair("error", "access_denied");
        }
        let key = CoreEdDsaPrivateSigningKey::from_ed25519_pem(TEST_KEY, None).unwrap();
        let mut claims = json!({
            "iss": CHATGPT_ISSUER, "sub": "signed-subject", "aud": ["issued-client"],
            "iat": now(), "exp": now() + 3600, "nonce": params["nonce"], "email": "fixture@example.test"
        });
        match case {
            "issuer" => claims["iss"] = json!("https://wrong.example"),
            "audience" => claims["aud"] = json!(["wrong-client"]),
            "expiry" => claims["exp"] = json!(now() - 3600),
            "nonce" => claims["nonce"] = json!("wrong-nonce"),
            "subject" => claims["sub"] = json!(""),
            "at-hash" => claims["at_hash"] = json!("AAAAAAAAAAAAAAAAAAAAAA"),
            _ => {}
        }
        let claims: openidconnect::IdTokenClaims<
            super::super::IdentityClaims,
            openidconnect::core::CoreGenderClaim,
        > = serde_json::from_value(claims).unwrap();
        let signed =
            super::super::IdToken::new(claims, &key, CoreJwsSigningAlgorithm::EdDsa, None, None)
                .unwrap();
        let mut jwks = json!({"keys": [key.as_verification_key()]});
        if case == "signature" {
            jwks["keys"][0]["x"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        }
        let mut token = json!({
            "access_token": if case == "empty-access" { "" } else { "fixture-access" }, "refresh_token": "fixture-refresh", "id_token": signed.to_string(),
            "token_type": "Bearer", "expires_in": 3600, "earliest_refresh_at": now() + 1800,
            "scope": "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
        });
        if case == "missing-scope" {
            token.as_object_mut().unwrap().remove("scope");
        } else if case == "no-refresh" {
            token.as_object_mut().unwrap().remove("refresh_token");
        }
        let exchanges = Arc::new(AtomicUsize::new(0));
        let pending = Arc::new(AtomicUsize::new(0));
        let count = exchanges.clone();
        let pending_before_exchange = pending.clone();
        let http = move |request: oauth2::HttpRequest| {
            let uri = request.uri().to_string();
            let body = if uri.ends_with("/.well-known/openid-configuration") {
                json!({
                    "issuer": CHATGPT_ISSUER, "authorization_endpoint": super::super::AUTHORIZE,
                    "token_endpoint": super::super::TOKEN, "jwks_uri": "https://auth.openai.com/fixture-jwks",
                    "response_types_supported": ["code"], "subject_types_supported": ["public"],
                    "id_token_signing_alg_values_supported": ["EdDSA"]
                })
            } else if uri.ends_with("/fixture-jwks") {
                jwks.clone()
            } else {
                assert_eq!(uri, super::super::TOKEN);
                assert_eq!(pending_before_exchange.load(Ordering::SeqCst), 1);
                let form: BTreeMap<_, _> = url::form_urlencoded::parse(request.body())
                    .map(|(key, value)| (key.into_owned(), value.into_owned()))
                    .collect();
                assert_eq!(form["client_id"], "issued-client");
                assert_eq!(form["redirect_uri"], redirect);
                assert_eq!(form["code"], "one-use-code");
                assert_eq!(form["resource"], CHATGPT_RESOURCE);
                let challenge = PkceCodeChallenge::from_code_verifier_sha256(
                    &PkceCodeVerifier::new(form["code_verifier"].clone()),
                );
                assert_eq!(challenge.as_str(), params["code_challenge"]);
                count.fetch_add(1, Ordering::SeqCst);
                token.clone()
            };
            async move {
                Ok(oauth2::http::Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(serde_json::to_vec(&body).unwrap())
                    .unwrap())
            }
        };
        let progress = AtomicUsize::new(0);
        let finish = authorization.finish_with_http(
            |id| {
                assert_eq!(id, "issued-client");
                pending.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            || {
                progress.fetch_add(1, Ordering::SeqCst);
            },
            &http,
        );
        let browser = async {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(5))
                .build()
                .unwrap();
            let mut invalid = callback.clone();
            invalid
                .query_pairs_mut()
                .append_pair("state", "duplicate-state");
            assert_eq!(client.get(invalid).send().await.unwrap().status(), 400);
            let mut wrong = callback.clone();
            wrong.set_query(Some(
                "state=wrong&code=must-not-exchange&client_id=issued-client",
            ));
            assert_eq!(client.get(wrong).send().await.unwrap().status(), 400);
            assert_eq!(exchanges.load(Ordering::SeqCst), 0);
            assert_eq!(client.get(callback).send().await.unwrap().status(), 200);
        };
        let (result, ()) = tokio::join!(finish, browser);
        let expected = usize::from(
            !matches!(case, "client" | "denied") && (case != "missing-client" || returning),
        );
        assert_eq!(progress.load(Ordering::SeqCst), expected);
        assert_eq!(exchanges.load(Ordering::SeqCst), expected);
        result
    }

    #[tokio::test]
    async fn signed_siwc_exchange_rejects_bad_callbacks_and_claims() {
        let connected = signed_flow("valid", None).await.unwrap();
        for case in [
            "signature",
            "issuer",
            "audience",
            "expiry",
            "nonce",
            "subject",
            "at-hash",
        ] {
            assert_eq!(
                signed_flow(case, None).await,
                Err(ChatGptAuthError::InvalidIdentity),
                "{case}"
            );
        }
        assert!(
            !signed_flow("missing-scope", None)
                .await
                .unwrap()
                .account
                .unwrap()
                .plan_usage_enabled()
        );
        let no_access = signed_flow("empty-access", None).await.unwrap();
        assert_eq!(
            no_access.state,
            super::super::ChatGptCredentialState::ReauthorizationRequired
        );
        let no_refresh = signed_flow("no-refresh", None).await.unwrap();
        assert!(no_refresh.account.as_ref().unwrap().plan_usage_enabled());
        assert_eq!(no_refresh.refresh_token, None);
        assert_eq!(
            signed_flow("missing-client", None).await,
            Err(ChatGptAuthError::InvalidIdentity)
        );
        let returning = ChatGptRegistrationHint {
            issued_client_id: "issued-client".into(),
            account: connected.account.clone(),
            id_token_hint: Some("secret-hint".into()),
            request_plan_consent: false,
        };
        assert!(signed_flow("missing-client", Some(returning)).await.is_ok());
        assert_eq!(
            signed_flow("denied", None).await,
            Err(ChatGptAuthError::AuthorizationDenied)
        );
        assert_eq!(
            signed_flow(
                "client",
                Some(ChatGptRegistrationHint {
                    issued_client_id: "issued-client".into(),
                    account: connected.account.clone(),
                    id_token_hint: None,
                    request_plan_consent: false,
                })
            )
            .await,
            Err(ChatGptAuthError::InvalidIdentity)
        );
        let mut old = connected.account.clone().unwrap();
        old.subject = "different-saved-subject".into();
        assert_eq!(
            signed_flow(
                "valid",
                Some(ChatGptRegistrationHint {
                    issued_client_id: "issued-client".into(),
                    account: Some(old),
                    id_token_hint: None,
                    request_plan_consent: false,
                })
            )
            .await,
            Err(ChatGptAuthError::InvalidIdentity)
        );
    }

    #[tokio::test]
    async fn callback_cancellation_releases_listener_and_partial_http_socket() {
        let authorization = ChatGptAuthorization::prepare(
            "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            None,
        )
        .await
        .unwrap();
        let address = authorization.listener.local_addr().unwrap();
        let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        socket
            .write_all(b"GET /auth/callback HTTP/1.1\r\n")
            .await
            .unwrap();
        let finish = authorization.finish_with_progress(|_| Ok(()), || {});
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(30), finish)
                .await
                .is_err()
        );
        let mut byte = [0_u8; 1];
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), socket.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        assert!(tokio::net::TcpStream::connect(address).await.is_err());
        let _rebound = TcpListener::bind(address).await.unwrap();
    }
}
