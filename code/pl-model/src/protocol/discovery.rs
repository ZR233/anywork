//! Endpoint-owned model discovery, independent of inference/model selection.

pub(crate) use pl_model_wire::discovery::enrich_unknown_model_fallback;
use pl_model_wire::{adapter::Adapter, catalog_http::CatalogResponse, discovery::models};

use super::{ProtocolEndpoint, ProtocolId};
use crate::{
    config::AccountConfig,
    model::{CatalogFormat, CatalogModel, NativeDeclaration},
};
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

pub use pl_protocol::ProviderFailureKind;

pub use pl_model_wire::discovery::{DiscoveryPolicy, ModelCatalogQueryError};

const MAX_DISCOVERY_PAGES: usize = 8;
const MAX_DISCOVERY_TOTAL_BYTES: usize = 4 * 1024 * 1024;

/// Only a successful, same-query observation may be used as a conditional request or metadata source.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelCatalogQueryCache {
    pub identity: String,
    pub etag: Option<String>,
    /// Successful route declarations, including supported online token pricing.
    pub models: Vec<CatalogModel>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ModelCatalogQueryResult {
    Updated {
        identity: String,
        etag: Option<String>,
        models: Vec<CatalogModel>,
    },
    NotModified {
        identity: String,
        etag: Option<String>,
    },
}

/// Immutable request identity + credentials. Debug intentionally exposes only safe fingerprint.
pub struct ModelCatalogQuery {
    endpoint: ProtocolEndpoint,
    url: Url,
    subscription: bool,
    identity: String,
    /// 上一版查询身份，仅用于配置迁移定位旧缓存文件。
    legacy_v1_identity: String,
    defaults: Vec<CatalogModel>,
    adapter: &'static Adapter,
    discovery: crate::config::ModelCatalogDiscovery,
}

impl std::fmt::Debug for ModelCatalogQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelCatalogQuery")
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

impl ModelCatalogQuery {
    /// Prepare the account’s compatible model-list request without selecting an inference model.
    /// # Errors
    /// Unsupported source/adapter, malformed URL/header or bundled packaging failure.
    pub fn for_account(account: &AccountConfig) -> Result<Self, ModelCatalogQueryError> {
        Self::for_account_with_registry(account, super::builtin_protocols())
    }

    pub fn for_account_with_registry(
        account: &AccountConfig,
        registry: super::ProtocolRegistry<'_>,
    ) -> Result<Self, ModelCatalogQueryError> {
        let subscription = account.uses_chatgpt_subscription();
        if subscription {
            account
                .subscription_registration()
                .map_err(|_| ModelCatalogQueryError::Authentication)?;
        }
        let discovery = account
            .discovery_profile()
            .map_err(|_| ModelCatalogQueryError::Configuration)?
            .ok_or(ModelCatalogQueryError::Unsupported)?;
        let (catalog_id, defaults) = match &account.catalog.bundled {
            Some(catalog) => (
                catalog.as_str(),
                account
                    .bundled_models(catalog)
                    .map_err(|_| ModelCatalogQueryError::Configuration)?,
            ),
            None => ("", Vec::new()),
        };
        let endpoint = account
            .to_endpoint_with_registry(registry)
            .map_err(|_| ModelCatalogQueryError::Configuration)?;
        let adapter = registry
            .resolve(&endpoint.protocol)
            .map_err(|_| ModelCatalogQueryError::Unsupported)?;
        let mut url =
            Url::parse(&endpoint.base_url).map_err(|_| ModelCatalogQueryError::Configuration)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(ModelCatalogQueryError::Configuration);
        }
        url.path_segments_mut()
            .map_err(|_| ModelCatalogQueryError::Configuration)?
            .pop_if_empty()
            .push("models");
        if !subscription && !adapter.discovery_query_params.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for &(name, value) in adapter.discovery_query_params {
                pairs.append_pair(name, value);
            }
        }
        let headers = endpoint
            .catalog_identity_headers()
            .map_err(|_| ModelCatalogQueryError::Configuration)?;
        // 当前身份包含厂商协议；同一 catalog/URL/headers 换成另一协议时，旧 decoder 的结果
        // 不能被复用。
        let identity = query_identity(
            b"model-catalog-query-v2",
            Some(&endpoint.protocol),
            catalog_id,
            discovery_transport_id(&discovery.transport),
            url.as_str(),
            &headers,
        );
        let identity = if subscription {
            subscription_catalog_identity(account)?
        } else if let Some(session) = &endpoint.authorization {
            let mut hash = Sha256::new();
            hash.update(identity.as_bytes());
            hash.update(session.registration_id().as_bytes());
            hex::encode(hash.finalize())
        } else {
            identity
        };
        let legacy_v1_identity = query_identity(
            b"model-catalog-query-v1",
            None,
            catalog_id,
            discovery_transport_id(&discovery.transport),
            url.as_str(),
            &headers,
        );
        let legacy_v1_identity = if subscription {
            // Do not adopt observations made under any legacy subscription protocol.
            identity.clone()
        } else {
            legacy_v1_identity
        };
        Ok(Self {
            adapter,
            endpoint,
            url,
            identity,
            subscription,
            legacy_v1_identity,
            defaults,
            discovery,
        })
    }

    /// Authentication / permission failures revoke the observed list, unlike a transient outage.
    /// The cache owner must stop publishing and remove that registration's failed snapshot.
    pub fn invalidates_cached_catalog(&self, error: &ModelCatalogQueryError) -> bool {
        self.subscription
            && matches!(
                error,
                ModelCatalogQueryError::Authentication
                    | ModelCatalogQueryError::Http { status: 401 | 403 }
            )
    }

    /// Used by the cache owner to bar legacy adoption for SIWC.
    pub fn uses_chatgpt_subscription(&self) -> bool {
        self.subscription
    }

    /// SHA-256 of the request version and the endpoint, protocol and credential identity.
    /// The account ID is a separate outer cache namespace.
    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// 上一版查询身份，仅供配置迁移定位该查询身份的旧缓存文件。
    ///
    /// 旧算法不含厂商协议；它不能用于当前 `execute`/缓存比较，也不是第二种正常身份。
    /// 迁移只在缓存升级边界使用这一身份定位历史快照。
    pub fn legacy_v1_identity_for_migration(&self) -> &str {
        &self.legacy_v1_identity
    }

    /// Query the catalog under a single ten-second deadline.
    /// Dropping this future releases the request; it never spawns a detached task or mutates a cache.
    /// # Errors
    /// Typed/redacted transport, HTTP, envelope, declaration or conditional-cache failure.
    pub async fn execute(
        &self,
        previous: Option<&ModelCatalogQueryCache>,
    ) -> Result<ModelCatalogQueryResult, ModelCatalogQueryError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        if let Some(cache) = previous {
            if cache.identity != self.identity {
                return Err(ModelCatalogQueryError::CacheIdentity);
            }
            crate::model::validate_inventory(&cache.models)
                .map_err(|_| ModelCatalogQueryError::Protocol)?;
            if cache.models.iter().any(|model| {
                !valid_discovery_transport(
                    &model.spec.binding.transport(),
                    &self.discovery.transport,
                )
            }) {
                return Err(ModelCatalogQueryError::Protocol);
            }
        }
        let subscription = self.endpoint.chatgpt_subscription();
        let previous =
            previous.filter(|_| subscription.is_none_or(|policy| policy.has_published_catalog()));
        let result = tokio::time::timeout_at(deadline, self.execute_inner(previous))
            .await
            .map_err(|_| ModelCatalogQueryError::Timeout)?;
        if let Some(policy) = subscription
            && result
                .as_ref()
                .is_err_and(|error| self.invalidates_cached_catalog(error))
        {
            policy.invalidate_catalog();
        }

        // Synchronous bounded decoding cannot yield to Tokio's timer. Never publish
        // a late success if decoding/normalization crossed the operation deadline.
        if tokio::time::Instant::now() >= deadline {
            return Err(ModelCatalogQueryError::Timeout);
        }
        result
    }

    fn parse_page(
        &self,
        bytes: &[u8],
    ) -> Result<pl_model_wire::discovery::ParsedCatalogPage, ModelCatalogQueryError> {
        use pl_model_wire::discovery::ParsedCatalogPage;
        if self.subscription {
            Ok(ParsedCatalogPage {
                records: pl_model_openai::catalog::chatgpt_records(bytes)?,
                next_page_token: None,
            })
        } else {
            (self.adapter.parse_catalog_page)(bytes)
        }
    }

    pub fn protocol(&self) -> &ProtocolId {
        &self.adapter.id
    }

    /// 缓存和网络共用供应商解析与校验，按当前目录重新推导没有声明的默认值。
    pub fn restore(
        &self,
        id: &str,
        rows: Vec<NativeDeclaration>,
        observation: crate::model::ModelObservation,
    ) -> Result<CatalogModel, ModelCatalogQueryError> {
        let mut records = Vec::with_capacity(rows.len());
        for row in rows {
            if (row.format == CatalogFormat::Subscription) != self.subscription {
                return Err(ModelCatalogQueryError::CacheIdentity);
            }
            let format = row.format;
            let bytes = serde_json::to_vec(&serde_json::json!({(row.envelope()):[row.fields]}))
                .map_err(|_| ModelCatalogQueryError::Protocol)?;
            let page = self.parse_page(&bytes)?;
            if page.records.len() != 1
                || page.records[0].id != id
                || page.records[0].native.as_ref().map(|r| r.format) != Some(format)
            {
                return Err(ModelCatalogQueryError::Protocol);
            }
            records.extend(page.records);
        }
        let defaults = self
            .defaults
            .iter()
            .find(|d| d.spec.metadata.model_id == id)
            .map(std::slice::from_ref)
            .unwrap_or_default();
        let mut restored = models(
            records,
            &self.discovery,
            self.adapter.discovery,
            None,
            defaults,
        )?;
        if self.subscription {
            bind_subscription_transport(&mut restored, &self.discovery.transport);
        }
        let mut model = restored.pop().ok_or(ModelCatalogQueryError::Protocol)?;
        if let Some(facts) = &mut model.observation {
            for (key, order) in &mut facts.fields {
                *order = observation.fields.get(key).copied().unwrap_or_default();
            }
            for (key, d) in &mut facts.parameter_defaults {
                if let Some(saved) = observation.parameter_defaults.get(key) {
                    d.order = saved.order;
                }
            }
            if facts.price_order.is_some() {
                facts.price_order = observation.price_order.or(facts.price_order);
            }
        }
        Ok(model)
    }

    async fn execute_inner(
        &self,
        previous: Option<&ModelCatalogQueryCache>,
    ) -> Result<ModelCatalogQueryResult, ModelCatalogQueryError> {
        let token = self
            .endpoint
            .resolve_bearer_token()
            .await
            .map_err(|error| catalog_credential_error(error, self.subscription))?;
        let headers = self
            .endpoint
            .request_headers(token.as_deref(), &HashMap::new())
            .map_err(|_| ModelCatalogQueryError::Configuration)?;
        let previous_etag = previous.and_then(|cache| cache.etag.as_deref());
        let response = if self.subscription {
            pl_model_wire::catalog_http::fetch_chatgpt(
                self.url.clone(),
                headers.clone(),
                previous_etag,
            )
            .await?
        } else {
            pl_model_wire::catalog_http::fetch(self.url.clone(), headers.clone(), previous_etag)
                .await?
        };
        let (bytes, page1_etag) = match response {
            CatalogResponse::Updated { bytes, etag } => (bytes, etag),
            CatalogResponse::NotModified { etag } => {
                let previous = previous
                    .filter(|_| previous_etag.is_some())
                    .ok_or(ModelCatalogQueryError::UnexpectedNotModified)?;
                return Ok(ModelCatalogQueryResult::NotModified {
                    identity: self.identity.clone(),
                    etag: etag.or_else(|| previous.etag.clone()),
                });
            }
        };
        let mut total_bytes = bytes.len();
        let first_page = self.parse_page(&bytes)?;
        let mut all_records = first_page.records;
        let mut next_token = first_page.next_page_token;
        let mut page_count = 1_usize;

        if let Some(token_param) = self.adapter.discovery_page_token_param {
            let mut seen_tokens = HashSet::new();
            while let Some(page_token) = next_token.take() {
                if page_token.trim().is_empty() {
                    break;
                }
                if !seen_tokens.insert(page_token.clone()) {
                    return Err(ModelCatalogQueryError::Protocol);
                }
                if page_count >= MAX_DISCOVERY_PAGES {
                    return Err(ModelCatalogQueryError::TooLarge);
                }
                let mut next_url = self.url.clone();
                next_url
                    .query_pairs_mut()
                    .append_pair(token_param, &page_token);
                let CatalogResponse::Updated { bytes, .. } =
                    pl_model_wire::catalog_http::fetch(next_url, headers.clone(), None).await?
                else {
                    return Err(ModelCatalogQueryError::UnexpectedNotModified);
                };
                total_bytes = total_bytes
                    .checked_add(bytes.len())
                    .filter(|&sum| sum <= MAX_DISCOVERY_TOTAL_BYTES)
                    .ok_or(ModelCatalogQueryError::TooLarge)?;
                let page = self.parse_page(&bytes)?;
                all_records.extend(page.records);
                next_token = page.next_page_token;
                page_count += 1;
            }
        }
        let etag = if page_count == 1 { page1_etag } else { None };
        let mut models = models(
            all_records,
            &self.discovery,
            self.adapter.discovery,
            if self.subscription {
                None
            } else {
                previous.map(|p| p.models.as_slice())
            },
            &self.defaults,
        )?;
        if self.subscription {
            bind_subscription_transport(&mut models, &self.discovery.transport);
        }
        Ok(ModelCatalogQueryResult::Updated {
            identity: self.identity.clone(),
            etag,
            models,
        })
    }
}

/// A SIWC subscription reaches models only through the public Responses endpoint, so every
/// observed member must bind that transport even when its slug matches a bundled definition
/// declared for another protocol or connection mode.
fn bind_subscription_transport(
    models: &mut [CatalogModel],
    transport: &crate::model::ModelTransportProfile,
) {
    for model in models {
        model.spec.binding.set_transport(transport.clone());
        pl_model_wire::protocol::chatgpt::restrict_inputs(model);
    }
}

pub(crate) fn subscription_catalog_identity(
    account: &AccountConfig,
) -> Result<String, ModelCatalogQueryError> {
    let (identity, session) = account
        .subscription_registration()
        .map_err(|_| ModelCatalogQueryError::Authentication)?;
    let mut hash = Sha256::new();
    for part in [
        "model-catalog-siwc-v1",
        pl_model_auth::chatgpt::CHATGPT_RESOURCE,
        &identity.issuer,
        &identity.subject,
        &identity.issued_client_id,
        session.registration_id(),
    ] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    Ok(hex::encode(hash.finalize()))
}

fn catalog_credential_error(
    error: pl_protocol::PureError,
    subscription: bool,
) -> ModelCatalogQueryError {
    match error {
        pl_protocol::PureError::HttpError(_) if subscription => ModelCatalogQueryError::Transport {
            kind: ProviderFailureKind::Transport,
            http_status: None,
        },
        _ => ModelCatalogQueryError::Authentication,
    }
}

pub(crate) use pl_model_wire::discovery::valid_discovery_transport;

/// Length-prefixed canonical query identity; vendor protocol is part of the current version.
fn query_identity(
    magic: &[u8],
    protocol: Option<&ProtocolId>,
    catalog: &str,
    discovery_transport: &str,
    url: &str,
    headers: &reqwest::header::HeaderMap,
) -> String {
    let mut hash = Sha256::new();
    let mut part = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    };
    part(magic);
    part(catalog.as_bytes());
    if let Some(protocol) = protocol {
        part(protocol.as_str().as_bytes());
    }
    part(discovery_transport.as_bytes());
    part(url.as_bytes());
    let mut sorted = headers.iter().collect::<Vec<_>>();
    sorted.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    for (name, value) in sorted {
        part(name.as_str().as_bytes());
        part(value.as_bytes());
    }
    hex::encode(hash.finalize())
}

fn discovery_transport_id(profile: &crate::model::ModelTransportProfile) -> &'static str {
    match (
        profile.protocol,
        profile.default_connection_mode,
        profile.supported_connection_modes.as_slice(),
    ) {
        (
            crate::protocol::WireApi::Responses,
            crate::protocol::ConnectionMode::WebSocket,
            [
                crate::protocol::ConnectionMode::WebSocket,
                crate::protocol::ConnectionMode::Http,
            ],
        ) => "responses-websocket",
        (
            crate::protocol::WireApi::Responses,
            crate::protocol::ConnectionMode::Http,
            [crate::protocol::ConnectionMode::Http],
        ) => "responses-http",
        (
            crate::protocol::WireApi::ChatCompletions,
            crate::protocol::ConnectionMode::Http,
            [crate::protocol::ConnectionMode::Http],
        ) => "chat-completions-http",
        (
            crate::protocol::WireApi::GeminiGenerateContent,
            crate::protocol::ConnectionMode::Http,
            [crate::protocol::ConnectionMode::Http],
        ) => "gemini-generate-content-http",
        _ => "unsupported",
    }
}

#[cfg(test)]
mod tests {
    use super::bind_subscription_transport;
    use crate::model::CatalogModel;
    use crate::model::ModelTransportProfile;

    #[test]
    fn subscription_credential_transport_failure_does_not_revoke_cached_eligibility() {
        use super::{ModelCatalogQuery, ModelCatalogQueryError, catalog_credential_error};
        let mut query =
            ModelCatalogQuery::for_account(&crate::config::AccountConfig::deepseek_template())
                .unwrap();
        query.subscription = true;
        let network = catalog_credential_error(
            pl_protocol::PureError::HttpError("synthetic network failure".into()),
            true,
        );
        assert!(matches!(network, ModelCatalogQueryError::Transport { .. }));
        assert!(!query.invalidates_cached_catalog(&network));
        let authentication = catalog_credential_error(
            pl_protocol::PureError::ConfigError("synthetic invalid grant".into()),
            true,
        );
        assert_eq!(authentication, ModelCatalogQueryError::Authentication);
        assert!(query.invalidates_cached_catalog(&authentication));
        assert_eq!(
            catalog_credential_error(
                pl_protocol::PureError::HttpError("synthetic delegated API failure".into()),
                false,
            ),
            ModelCatalogQueryError::Authentication,
            "the existing API credential mapping is unchanged",
        );
    }

    #[test]
    fn subscription_catalog_never_advertises_native_audio() {
        let mut models = vec![CatalogModel::compatible("gpt-6.3-astra")];
        let model = &mut models[0];
        model
            .spec
            .capabilities
            .input
            .push(pl_model_wire::discovery::responses_audio_input());
        model
            .spec
            .binding
            .request
            .media
            .push(pl_model_wire::discovery::responses_audio_profile());
        bind_subscription_transport(&mut models, &ModelTransportProfile::responses_http());
        let model = &models[0];
        assert!(
            !model
                .spec
                .capabilities
                .supports_input_modality(crate::model::ModelModality::Audio)
        );
        assert!(
            model
                .spec
                .binding
                .request
                .media
                .iter()
                .all(|profile| profile.modality != crate::model::ModelModality::Audio)
        );
    }

    #[test]
    fn subscription_observation_binds_the_responses_transport() {
        // A slug that also exists as a bundled Chat Completions definition must still be bound
        // to Responses once it is observed through a SIWC subscription catalog.
        let mut models = vec![CatalogModel::compatible("gpt-image-2")];
        models[0]
            .spec
            .binding
            .set_transport(ModelTransportProfile::chat_completions_http());
        bind_subscription_transport(&mut models, &ModelTransportProfile::responses_http());
        assert_eq!(
            models[0].spec.binding.transport(),
            ModelTransportProfile::responses_http()
        );
    }
}
