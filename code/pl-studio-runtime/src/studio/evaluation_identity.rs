//! Evaluation identity is frozen independently of the configurable account selector.
use any_agent::{context::OpaquePayload, thread::ThreadSnapshot};
use anyhow::{Context, Result, ensure};
use pl_model::{
    config::{AccountAuthenticationMethod, AccountConfig},
    model::ModelDefinition,
};
use sha2::{Digest, Sha256};
use url::Url;

pub(super) const EXTENSION: &str = "studio.evaluation-model";
const FORMAT: &str = "pl.studio.evaluation-model";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct EvaluationGroup {
    pub(super) scope: String,
    pub(super) model_id: String,
}

impl EvaluationGroup {
    pub(crate) fn storage_group(&self) -> pl_studio_storage::agent_evaluations::EvaluationGroup {
        pl_studio_storage::agent_evaluations::EvaluationGroup {
            scope: self.scope.clone(),
            model_id: self.model_id.clone(),
        }
    }

    pub(super) fn for_route(
        config: &crate::StudioConfig,
        route: &pl_model::config::ResolvedModelRoute,
    ) -> Result<Option<Self>> {
        let account = config
            .models
            .accounts
            .get(&route.account_id)
            .context("resolved evaluation account is missing")?;
        Self::for_binding(account, &route.model)
    }

    /// Use a known deployment only when the declared template and normalized endpoint agree.
    /// A copied model catalog or tariff cannot establish a service's identity.
    pub(super) fn for_binding(
        account: &AccountConfig,
        model: &ModelDefinition,
    ) -> Result<Option<Self>> {
        let Some(service) = service_address(&account.base_url) else {
            return Ok(None);
        };
        let supplier = if account.authentication == AccountAuthenticationMethod::ChatGpt
            && service_address(pl_model_auth::chatgpt::CODEX_RESOURCE).as_ref() == Some(&service)
        {
            Some("openai")
        } else if let Some(id) = account.template_id() {
            pl_model::config::builtin_account_catalog()?
                .templates
                .into_iter()
                .find(|template| &template.id == id)
                .filter(|template| {
                    service_address(&template.account.base_url).as_ref() == Some(&service)
                })
                .and_then(|template| template.supplier_id)
        } else {
            None
        };
        let scope = match supplier {
            Some(id) => format!("supplier:{id}"),
            None => {
                let digest = Sha256::digest(service.as_bytes());
                format!("service:v1:{}", hex::encode(digest))
            }
        };
        Ok(Some(Self {
            scope,
            model_id: model
                .extra
                .binding
                .request
                .api_model
                .clone()
                .unwrap_or_else(|| model.base.slug.clone()),
        }))
    }

    /// Legacy identity is deliberately not part of any current service's detail/summary.
    pub(super) fn legacy(account_id: &str, model_id: &str) -> Self {
        Self {
            scope: format!("legacy:{account_id}"),
            model_id: model_id.to_owned(),
        }
    }

    pub(super) fn encode(&self) -> Result<OpaquePayload> {
        Ok(OpaquePayload::new(FORMAT, 1, serde_json::to_string(self)?)?)
    }

    pub(super) fn saved(snapshot: &ThreadSnapshot) -> Result<Option<Self>> {
        let Some(record) = snapshot.extensions.get(EXTENSION) else {
            return Ok(None);
        };
        let payload = &record.payload;
        ensure!(
            payload.format() == FORMAT && payload.version() == 1,
            "unsupported frozen evaluation identity codec"
        );
        Ok(Some(serde_json::from_str(payload.content())?))
    }
}

fn service_address(base_url: &str) -> Option<String> {
    let url = Url::parse(base_url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return None;
    }
    // Origin normalizes the host/default port and excludes userinfo. Query and fragment
    // are not service identifiers (and may contain credentials); a deployment path is.
    Some(format!(
        "{}{}",
        url.origin().ascii_serialization(),
        url.path().trim_end_matches('/')
    ))
}

#[cfg(test)]
mod tests;
