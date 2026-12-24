//! Stable account cache hints, independent of execution and diagnostic identities.
use crate::{
    model::ModelDefinition,
    protocol::{ProtocolEndpoint, WireApi},
};
use pl_model_types::model::CacheScopeId;
use sha2::{Digest, Sha256};

/// Conversations can share a lineage. Auxiliary traffic always belongs to the actual thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptCacheScope {
    id: CacheScopeId,
    purpose: Option<String>,
}

impl PromptCacheScope {
    pub fn conversation(id: CacheScopeId) -> Self {
        Self { id, purpose: None }
    }

    pub fn auxiliary(thread_id: &str, purpose: impl Into<String>) -> Self {
        Self {
            id: CacheScopeId::for_thread(thread_id),
            purpose: Some(purpose.into()),
        }
    }

    pub(super) fn resolve(
        &self,
        account_id: &str,
        endpoint: &ProtocolEndpoint,
        model: &ModelDefinition,
    ) -> pl_protocol::Result<Option<String>> {
        if self.id.as_str().trim().is_empty()
            || self.purpose.as_ref().is_some_and(|p| p.trim().is_empty())
        {
            return Err(pl_protocol::PureError::ConfigError(
                "prompt cache scope requires a nonempty scope ID and auxiliary purpose".into(),
            ));
        }
        if !endpoint
            .effective_prompt_cache_policy(model)
            .uses_prompt_cache_key()
        {
            return Ok(None);
        }
        Ok(Some(self.digest(account_id, endpoint, model)))
    }

    fn digest(
        &self,
        account_id: &str,
        endpoint: &ProtocolEndpoint,
        model: &ModelDefinition,
    ) -> String {
        let isolation = binding_cache_namespace(account_id, endpoint);
        cache_digest(
            &isolation,
            self.id.as_str(),
            self.purpose.as_deref(),
            &model.base.slug,
            model.extra.binding.transport.protocol,
        )
    }
}

/// Persisted route provenance uses the original domain and binding label, never a fork ID.
pub(super) fn route_identity(
    isolation: &str,
    binding: &str,
    model: &str,
    protocol: WireApi,
) -> String {
    format!(
        "pl:{}",
        cache_digest(isolation, binding, None, model, protocol)
    )
}

fn cache_digest(
    isolation: &str,
    scope: &str,
    purpose: Option<&str>,
    model: &str,
    protocol: WireApi,
) -> String {
    let domain = match purpose {
        Some(_) => "pl-model/auxiliary-cache-key/v1",
        None => "pl-model/cache-key/v2",
    };
    let wire = match protocol {
        WireApi::Responses => "responses",
        WireApi::ChatCompletions => "chatCompletions",
        WireApi::GeminiGenerateContent => "geminiGenerateContent",
    };
    let mut hash = Sha256::new();
    for part in [domain, isolation, scope]
        .into_iter()
        .chain(purpose)
        .chain([model, wire])
    {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hex::encode(hash.finalize())
}

/// Creates an account/deployment isolation namespace without exposing endpoint credentials.
/// Only configured connection material participates; execution IDs and generated transport headers do not.
/// The stable account ID is part of the namespace, so renaming the surrounding API cannot turn the
/// same account into a different physical binding.
pub fn binding_cache_namespace(
    account_id: &str,
    endpoint: &crate::protocol::ProtocolEndpoint,
) -> String {
    let mut hash = Sha256::new();
    let mut field = |value: &[u8]| {
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value);
    };
    field(b"pl-model/cache-isolation/v1");
    field(account_id.as_bytes());
    field(endpoint.base_url.as_bytes());
    if let Some(session) = &endpoint.authorization {
        field(session.registration_id().as_bytes());
    }
    field(
        endpoint
            .bearer_token
            .as_deref()
            .unwrap_or_default()
            .as_bytes(),
    );
    let mut headers = endpoint
        .http_headers
        .iter()
        .flat_map(|headers| headers.iter())
        .map(|(name, value)| (name.to_ascii_lowercase(), value.as_str()))
        .collect::<Vec<_>>();
    headers.sort();
    for (name, value) in headers {
        field(name.as_bytes());
        field(value.as_bytes());
    }
    format!("binding:{}", hex::encode(hash.finalize()))
}

/// HTTP and WebSocket handshakes share one transport-owned affinity policy.
#[derive(Default, PartialEq, Eq)]
pub(super) struct SessionAffinity {
    unique_request_id: bool,
    names: &'static [&'static str],
    value: String,
}

impl SessionAffinity {
    pub(super) fn for_request(
        runtime: &super::ModelRuntime,
        scope: Option<&PromptCacheScope>,
        transport: crate::protocol::ConnectionMode,
        prepared: &pl_model_wire::wire_codec::PreparedHttpRequest,
    ) -> Self {
        let Some(scope) = scope else {
            return Self::default();
        };
        let names = runtime.endpoint.session_affinity_headers(&runtime.model);
        // Even when no headers are sent, a socket owns a private response continuation.
        if names.is_empty() && transport != crate::protocol::ConnectionMode::WebSocket {
            return Self::default();
        }
        // Chat Completions can use affinity without accepting prompt_cache_key.
        let value = prepared
            .body
            .get("prompt_cache_key")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                scope.digest(&runtime.account_id, &runtime.endpoint, &runtime.model)
            });
        let unique_request_id = runtime.endpoint.chatgpt_subscription().is_none()
            && runtime.endpoint.base_url.trim_end_matches('/')
                == pl_model_wire::protocol::chatgpt::RESOURCE;
        Self {
            names,
            value,
            unique_request_id,
        }
    }

    pub(super) fn apply(
        &self,
        headers: &mut reqwest::header::HeaderMap,
    ) -> pl_protocol::Result<()> {
        for &name in self.names {
            // Generate per HTTP attempt or handshake, outside the socket reuse key.
            let request_id;
            let raw = if name == "x-client-request-id" && self.unique_request_id {
                request_id = uuid::Uuid::new_v4().to_string();
                &request_id
            } else {
                &self.value
            };
            let mut value = reqwest::header::HeaderValue::from_str(raw).map_err(|_| {
                pl_protocol::PureError::Protocol("Invalid session affinity value".into())
            })?;
            value.set_sensitive(true);
            headers.entry(name).or_insert(value);
        }
        Ok(())
    }
}
