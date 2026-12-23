//! Runtime-only SIWC policy selected by the account authentication binding.

use super::{ApiKeyHeaderScheme, ProtocolEndpoint};
use crate::{PureError, Result};
use reqwest::{Method, Request, header};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// SIWC preview limits constrain native inputs, never the user's ability to share a location.
/// <https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations>
pub fn supports_input(modality: crate::model::ModelModality) -> bool {
    use crate::model::ModelModality::*;
    matches!(modality, Text | Image | File)
}

pub fn restrict_inputs(model: &mut crate::model::ModelDefinition) {
    model
        .extra
        .capabilities
        .input
        .retain(|input| supports_input(input.modality));
    model
        .extra
        .binding
        .request
        .media
        .retain(|profile| supports_input(profile.modality));
}

pub const RESOURCE: &str = "https://api.openai.com/v1";
pub const MANAGE_USAGE_URL: &str = "https://chatgpt.com/settings/usage";

pub const NATIVE_COMPACTION_DISABLED: &str =
    "Anywork uses text summaries for ChatGPT subscriptions; choose Auto or Disabled";

/// Account-owned availability; shared by frozen routes, scoped by issued registration.
#[derive(Clone, Default)]
pub struct ChatGptAvailability(Arc<Mutex<AdmissionState>>);

#[derive(Default)]
struct AdmissionState {
    paused: HashMap<String, SubscriptionPause>,
    catalog: Option<LiveCatalog>,
}

#[derive(Clone, Copy)]
pub enum SubscriptionPause {
    UsageLimit,
    Ineligible,
}

struct LiveCatalog {
    credential_generation: String,
    registration: String,
    /// Slug -> official model web search declaration.
    admitted: HashMap<String, bool>,
}

impl ChatGptAvailability {
    /// Replace the registration's projection only on committed publication. Do not call from
    /// a speculative settings draft or a validation copy of the account.
    pub fn publish_catalog(
        &self,
        registration: String,
        credential_generation: String,
        admitted: HashMap<String, bool>,
    ) -> Result<()> {
        self.lock()?.catalog = Some(LiveCatalog {
            credential_generation,
            registration,
            admitted,
        });
        Ok(())
    }

    pub fn has_catalog(&self, registration: &str, credential_generation: &str) -> bool {
        self.lock().is_ok_and(|state| {
            state.catalog.as_ref().is_some_and(|catalog| {
                catalog.registration == registration
                    && catalog.credential_generation == credential_generation
            })
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, AdmissionState>> {
        self.0
            .lock()
            .map_err(|_| PureError::ConfigError("ChatGPT admission state unavailable".into()))
    }
}

impl std::fmt::Debug for ChatGptAvailability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChatGptAvailability(..)")
    }
}

impl PartialEq for ChatGptAvailability {
    fn eq(&self, _other: &Self) -> bool {
        // Volatile execution state is not a configuration change.
        true
    }
}

impl Eq for ChatGptAvailability {}

/// A compact handle to an immutable subscription binding. Route clones share
/// the binding and its account-owned admission state.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatGptSubscription(Arc<SubscriptionBinding>);

#[derive(PartialEq, Eq)]
struct SubscriptionBinding {
    registration: String,
    credential_generation: String,
    availability: ChatGptAvailability,
    hosted_search: bool,
}

impl std::fmt::Debug for ChatGptSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatGptSubscription")
            .field("hosted_search", &self.0.hosted_search)
            .finish_non_exhaustive()
    }
}

impl ChatGptSubscription {
    pub fn new(
        registration: String,
        credential_generation: String,
        availability: ChatGptAvailability,
        hosted_search: bool,
    ) -> Self {
        Self(Arc::new(SubscriptionBinding {
            registration,
            credential_generation,
            availability,
            hosted_search,
        }))
    }

    pub fn validate_model(&self, slug: &str, web_search: bool) -> Result<()> {
        let state = self.0.availability.lock()?;
        let Some(search_allowed) = state
            .catalog
            .as_ref()
            .filter(|catalog| self.matches_catalog(catalog))
            .and_then(|catalog| catalog.admitted.get(slug))
        else {
            return Err(PureError::ConfigError(format!(
                "ChatGPT model {slug} is not in the current official catalog; refresh and select an eligible model"
            )));
        };
        if web_search && (!self.0.hosted_search || !search_allowed) {
            return Err(PureError::ConfigError(
                "ChatGPT request.tools.web_search requires confirmed model and account support"
                    .into(),
            ));
        }
        if let Some(reason) = state.paused.get(&self.0.registration) {
            return Err(PureError::ConfigError(match reason {
                SubscriptionPause::UsageLimit => format!(
                    "ChatGPT subscription usage is paused for this registration. Manage usage: {MANAGE_USAGE_URL}"
                ),
                SubscriptionPause::Ineligible => {
                    "ChatGPT plan usage is unavailable for this account or workspace".into()
                }
            }));
        }
        Ok(())
    }

    pub fn pause_usage(&self, reason: SubscriptionPause) {
        if let Ok(mut state) = self.0.availability.lock()
            && state
                .catalog
                .as_ref()
                .is_some_and(|catalog| self.matches_catalog(catalog))
        {
            state.paused.insert(self.0.registration.clone(), reason);
        }
    }

    fn matches_catalog(&self, catalog: &LiveCatalog) -> bool {
        catalog.registration == self.0.registration
            && catalog.credential_generation == self.0.credential_generation
    }

    /// Reject old snapshots for this registration without revoking a replacement owner.
    pub fn invalidate_catalog(&self) {
        if let Ok(mut state) = self.0.availability.lock()
            && state
                .catalog
                .as_ref()
                .is_some_and(|catalog| self.matches_catalog(catalog))
        {
            state.catalog = None;
        }
    }

    pub fn has_published_catalog(&self) -> bool {
        self.0.availability.lock().is_ok_and(|state| {
            state
                .catalog
                .as_ref()
                .is_some_and(|catalog| self.matches_catalog(catalog))
        })
    }

    /// Called only by the owner on an explicit user request to recheck eligibility.
    pub fn retry_usage(&self) -> Result<()> {
        self.0
            .availability
            .lock()?
            .paused
            .remove(&self.0.registration);
        Ok(())
    }
}

/// All SIWC request headers are transport-owned; none are configurable.
pub fn validate_headers(headers: &HashMap<String, String>) -> Result<()> {
    validate_header_names(headers.keys().map(String::as_str), &[])
}

fn validate_header_names<'a>(
    names: impl IntoIterator<Item = &'a str>,
    allowed: &[&str],
) -> Result<()> {
    let mut seen = HashSet::new();
    for name in names {
        let Some(allowed) = allowed.iter().find(|item| name.eq_ignore_ascii_case(item)) else {
            return Err(PureError::ConfigError(format!(
                "ChatGPT does not permit header {name:?}"
            )));
        };
        if !seen.insert(allowed) {
            return Err(PureError::ConfigError(format!(
                "ChatGPT does not permit duplicate header {name:?}"
            )));
        }
    }
    Ok(())
}

/// Check the final application-supplied headers and official destination before inference.
/// The HTTP client still supplies ordinary framing and connection headers.
pub fn validate_responses_request(request: &Request) -> Result<()> {
    if request.method() != Method::POST
        || request.url().as_str().strip_prefix(RESOURCE) != Some("/responses")
    {
        return Err(PureError::ConfigError(
            "ChatGPT requires the official Responses HTTP inference endpoint".into(),
        ));
    }
    validate_wire_headers(request, &["authorization", "accept", "content-type"])?;
    let headers = request.headers();
    if headers
        .get(header::ACCEPT)
        .is_none_or(|value| value != "text/event-stream")
        || headers
            .get(header::CONTENT_TYPE)
            .is_none_or(|value| value != "application/json")
    {
        return Err(PureError::ConfigError(
            "ChatGPT Responses requires JSON input and an event stream".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_catalog_request(request: &Request) -> Result<()> {
    if request.method() != Method::GET
        || request.url().as_str().strip_prefix(RESOURCE) != Some("/models")
    {
        return Err(PureError::ConfigError(
            "ChatGPT requires the official Models HTTP catalog endpoint".into(),
        ));
    }
    validate_wire_headers(request, &["authorization", "if-none-match"])
}

fn validate_wire_headers(request: &Request, allowed: &[&str]) -> Result<()> {
    let headers = request.headers();
    // Iteration visits every value, not just one entry per name.
    validate_header_names(headers.iter().map(|(name, _)| name.as_str()), allowed)?;
    if !headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| {
            !token.is_empty()
                && !token
                    .bytes()
                    .any(|byte| byte.is_ascii_whitespace() || byte == b',')
        })
    {
        return Err(PureError::ConfigError(
            "ChatGPT requires a single bearer credential".into(),
        ));
    }
    Ok(())
}

pub(super) fn validate_endpoint(endpoint: &ProtocolEndpoint) -> Result<()> {
    if endpoint.base_url != RESOURCE
        || endpoint.protocol.as_str() != "open_ai"
        || endpoint.api_key_header != ApiKeyHeaderScheme::AuthorizationBearer
        || endpoint.bearer_token.is_some()
        || endpoint.authorization.as_ref().is_none_or(|credential| {
            endpoint.chatgpt_subscription().is_none_or(|subscription| {
                credential.registration_id() != subscription.0.credential_generation
            })
        })
    {
        return Err(PureError::ConfigError(
            "ChatGPT requires its bound credential and the official OpenAI resource".into(),
        ));
    }
    if let Some(headers) = &endpoint.http_headers {
        validate_headers(headers)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_denial_cannot_pause_a_replacement_credential() {
        let availability = ChatGptAvailability::default();
        let binding = |generation: &str| {
            ChatGptSubscription::new(
                "issued".into(),
                generation.into(),
                availability.clone(),
                false,
            )
        };
        let old = binding("old");
        let current = binding("current");
        availability
            .publish_catalog(
                "issued".into(),
                "current".into(),
                [("model".into(), false)].into(),
            )
            .unwrap();
        old.pause_usage(SubscriptionPause::Ineligible);
        current.validate_model("model", false).unwrap();
        current.pause_usage(SubscriptionPause::Ineligible);
        assert!(current.validate_model("model", false).is_err());
        current.retry_usage().unwrap();
        current.validate_model("model", false).unwrap();
    }
}
