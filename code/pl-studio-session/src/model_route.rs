//! Durable model selectors are separate from the physical provider binding resolved at runtime.

use any_agent::{
    context::OpaquePayload,
    thread::{ThreadSnapshot, extensions::ExtensionRecord},
};
use anyhow::{Context, Result, bail};
use pl_model::config::{AccountId, ModelRouteConfig, ReasoningEffort};

pub const MODEL_ROUTE_EXTENSION: &str = "studio.model-route";
pub const MODEL_ROUTE_FORMAT: &str = "pl.studio.model-route";
pub const AGENT_PROFILE_EXTENSION: &str = "studio.agent-profile";
pub const AGENT_PROFILE_FORMAT: &str = "pl.studio.agent-profile";
const FORMAT_VERSION: u32 = 2;

/// Root Thread selection stored atomically with its model and effort. Global
/// model routes and frozen Agent Profiles do not carry session speed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ThreadModelSelection {
    #[serde(flatten)]
    pub model: ModelRouteConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
}

impl From<ModelRouteConfig> for ThreadModelSelection {
    fn from(model: ModelRouteConfig) -> Self {
        Self {
            model,
            service_tier: None,
        }
    }
}

impl ThreadModelSelection {
    pub fn resolve(
        &self,
        config: &pl_studio_config::desired::StudioConfig,
    ) -> pl_model::Result<pl_model::config::ResolvedModelRoute> {
        config
            .models
            .resolve_route(pl_studio_config::root_agent_route_id(), &self.model)?
            .with_service_tier(self.service_tier.as_deref())
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavedModelRoute {
    pub route: ThreadModelSelection,
    pub revision: u64,
}

impl SavedModelRoute {
    pub fn snapshot(self, available: bool) -> pl_studio_protocol::ThreadModelRouteSnapshot {
        pl_studio_protocol::ThreadModelRouteSnapshot {
            account_id: self.route.model.account_id.into_string(),
            model_id: self.route.model.model_id,
            effort: self
                .route
                .model
                .effort
                .map(|effort| effort.as_str().to_owned()),
            service_tier: self.route.service_tier,
            revision: self.revision,
            available,
            unavailable_reason: (!available)
                .then(|| "the selected model binding is unavailable".to_owned()),
        }
    }
}

pub fn projected(
    state: &ThreadSnapshot,
) -> Result<Option<pl_studio_protocol::ThreadModelRouteSnapshot>> {
    let child = state.extensions.contains_key(AGENT_PROFILE_EXTENSION);
    Ok(route_record(state, child)?.map(|(record, route)| {
        SavedModelRoute {
            route,
            revision: record.revision,
        }
        .snapshot(state.model_available)
    }))
}

pub fn encode(route: &ThreadModelSelection) -> Result<OpaquePayload> {
    Ok(OpaquePayload::new(
        MODEL_ROUTE_FORMAT,
        FORMAT_VERSION,
        serde_json::to_string(route)?,
    )?)
}

pub fn decode(payload: &OpaquePayload) -> Result<ThreadModelSelection> {
    decode_route_payload(payload, MODEL_ROUTE_FORMAT, "model route")
}

pub fn saved(state: &ThreadSnapshot) -> Result<Option<SavedModelRoute>> {
    state
        .extensions
        .get(MODEL_ROUTE_EXTENSION)
        .map(|record| {
            Ok(SavedModelRoute {
                route: decode(&record.payload)?,
                revision: record.revision,
            })
        })
        .transpose()
}

pub fn encode_profile(profile: &pl_studio_protocol::AgentProfileSnapshot) -> Result<OpaquePayload> {
    Ok(OpaquePayload::new(
        AGENT_PROFILE_FORMAT,
        FORMAT_VERSION,
        serde_json::to_string(profile)?,
    )?)
}

pub fn saved_profile(
    state: &ThreadSnapshot,
) -> Result<Option<(pl_studio_protocol::AgentProfileSnapshot, u64)>> {
    state
        .extensions
        .get(AGENT_PROFILE_EXTENSION)
        .map(|record| {
            Ok((
                decode_profile_payload(&record.payload, AGENT_PROFILE_FORMAT, "Agent Profile")?,
                record.revision,
            ))
        })
        .transpose()
}

/// The Profile frozen at creation is the only Agent identity a restored child may consume.
///
/// A missing snapshot fails with the original checkpoint preserved: rebuilding it from the
/// current catalog, an empty instruction body or a synthesized revision would fabricate an
/// executable Agent that the session never had.
pub fn required_saved_profile(
    state: &ThreadSnapshot,
    child_id: &str,
) -> Result<pl_studio_protocol::AgentProfileSnapshot> {
    saved_profile(state)?
        .map(|(profile, _)| profile)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "child {child_id} has no frozen Agent Profile; checkpoint and history preserved"
            )
        })
}

pub fn profile_route(
    profile: &pl_studio_protocol::AgentProfileSnapshot,
) -> Result<ModelRouteConfig> {
    Ok(ModelRouteConfig {
        account_id: AccountId::new(profile.account_id.clone())?,
        model_id: profile.model_id.clone(),
        effort: profile.effort.clone().map(ReasoningEffort::new),
    })
}

/// Structural placeholder for history-only restoration. It is never installed as an executable
/// model and is never a directory/query identity; saved selectors/Profile remain authoritative.
/// In particular, withdrawal must not re-import an identically named bundled model.
pub fn unavailable_placeholder(
    config: &pl_studio_config::desired::StudioConfig,
    role: pl_model::config::AgentRoleId,
    selector: &ModelRouteConfig,
) -> Result<pl_model::config::ResolvedModelRoute> {
    let account = config.models.accounts.get(&selector.account_id);
    let entry = match account {
        Some(account) => account
            .effective_catalog(None)?
            .into_iter()
            .find(|entry| entry.model.base.slug == selector.model_id),
        None => None,
    };
    let (model, context) = match entry {
        Some(entry) => (entry.model, entry.context),
        None => {
            let model = pl_model::model::ModelDefinition::compatible(&selector.model_id);
            let context =
                model.resolve_context(None, pl_model::model::AutoCompactDefaultPolicy::Bundled);
            (model, context)
        }
    };
    // The restored actor stays LeaveUnbound, even if the saved account still exists.
    // Do not resolve an address or credentials just to display history.
    let endpoint = match account {
        Some(account) => pl_model::protocol::ProtocolEndpoint::new(
            account.protocol.clone(),
            account.name.clone(),
            "",
        ),
        None => pl_model::protocol::providers::openai::compatible_endpoint(
            selector.account_id.as_str(),
            "",
        ),
    };
    let effort = model.default_effort().map(ReasoningEffort::new);
    let remote_compaction_policy = pl_model::config::RemoteCompactionPolicy::Auto;
    let compaction_mode = pl_model::config::resolve_compaction_mode(
        remote_compaction_policy,
        model.extra.binding.transport.protocol,
        endpoint.service_capabilities.remote_compaction,
    );
    Ok(pl_model::config::ResolvedModelRoute {
        billing_context: pl_model::model::BillingContext {
            account_id: selector.account_id.clone(),
            account_model_id: None,
            model_identity: pl_model::model::CanonicalModelId::new(
                "unresolved",
                selector.model_id.clone(),
            )?,
            started_at: 0,
            service_tier: None,
            standard_tariffs: Vec::new(),
            billing_policy: pl_model::model::BillingPolicy::Unknown,
        },
        role,
        account_id: selector.account_id.clone(),
        endpoint,
        model,
        context,
        effort,
        service_tier: None,
        response_idle_timeout: account.map_or(
            pl_model::config::DEFAULT_RESPONSE_IDLE_TIMEOUT,
            pl_model::config::AccountConfig::response_idle_timeout,
        ),
        remote_compaction_policy,
        compaction_mode,
    })
}

pub fn route_record(
    state: &ThreadSnapshot,
    child: bool,
) -> Result<Option<(&ExtensionRecord, ThreadModelSelection)>> {
    if child {
        let Some(record) = state.extensions.get(AGENT_PROFILE_EXTENSION) else {
            return Ok(None);
        };
        let profile: pl_studio_protocol::AgentProfileSnapshot =
            decode_profile_payload(&record.payload, AGENT_PROFILE_FORMAT, "Agent Profile")?;
        Ok(Some((record, profile_route(&profile)?.into())))
    } else {
        let Some(record) = state.extensions.get(MODEL_ROUTE_EXTENSION) else {
            return Ok(None);
        };
        Ok(Some((record, decode(&record.payload)?)))
    }
}

/// Availability describes next admission, not whether an old in-flight session is still resident.
/// This never changes the saved selector or tears down a running model.
pub fn annotate_availability(
    route: Option<&mut pl_studio_protocol::ThreadModelRouteSnapshot>,
    thread: &pl_studio_protocol::Thread,
    config: &pl_studio_config::desired::StudioConfig,
) -> Result<()> {
    let Some(route) = route else {
        return Ok(());
    };
    let selector = ModelRouteConfig {
        account_id: AccountId::new(route.account_id.clone())?,
        model_id: route.model_id.clone(),
        effort: route.effort.clone().map(ReasoningEffort::new),
    };
    let resolved = if thread.parent_thread_id.is_some() {
        crate::delegation::resolve_child_selection(
            config,
            pl_model::config::AgentRoleId::new(thread.role.clone())?,
            &selector,
        )
    } else {
        ThreadModelSelection {
            model: selector,
            service_tier: route.service_tier.clone(),
        }
        .resolve(config)
        .and_then(|route| {
            crate::delegation::validate_credential(&route)?;
            Ok(route)
        })
    };
    match resolved {
        Ok(_) => {
            route.available = true;
            route.unavailable_reason = None;
        }
        Err(error) => {
            route.available = false;
            route.unavailable_reason = Some(error.to_string());
        }
    }
    Ok(())
}

fn decode_route_payload(
    payload: &OpaquePayload,
    expected_format: &str,
    label: &str,
) -> Result<ThreadModelSelection> {
    if payload.format() != expected_format || payload.version() != FORMAT_VERSION {
        bail!(
            "unsupported saved {label} codec {} version {}; explicit recovery migration required",
            payload.format(),
            payload.version()
        );
    }
    serde_json::from_str(payload.content()).with_context(|| format!("decode saved {label}"))
}

#[cfg(test)]
#[path = "model_route_tests.rs"]
mod tests;
fn decode_profile_payload(
    payload: &OpaquePayload,
    expected_format: &str,
    label: &str,
) -> Result<pl_studio_protocol::AgentProfileSnapshot> {
    if payload.format() != expected_format || payload.version() != FORMAT_VERSION {
        bail!(
            "unsupported saved {label} codec {} version {}; explicit recovery migration required",
            payload.format(),
            payload.version()
        );
    }
    serde_json::from_str(payload.content()).with_context(|| format!("decode saved {label}"))
}
