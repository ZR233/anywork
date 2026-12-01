use pl_model::{
    PureError,
    config::{AccountId, AgentRoleId, ResolvedModelRoute},
    model::{AutoCompactDefaultPolicy, ModelDefinition, ModelTransportProfile, PricingMode},
    protocol::providers::openai,
    runtime::{HostedTool, ThreadModel, from_route},
};

/// A model target resolved once when the agent is built or restored.
#[derive(Debug, Clone)]
pub struct ModelTarget(Target);

#[derive(Debug, Clone)]
enum Target {
    OpenAi {
        endpoint: Box<pl_model::protocol::ProtocolEndpoint>,
        model_id: String,
    },
    Resolved(Box<ResolvedModelRoute>),
}

impl ModelTarget {
    /// Selects the OpenAI Responses API using an explicit bearer credential.
    pub fn openai(api_key: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self::openai_with_base_url(api_key, model_id, None)
    }

    /// Selects the OpenAI Responses API with an optional endpoint override.
    pub fn openai_with_base_url(
        api_key: impl Into<String>,
        model_id: impl Into<String>,
        base_url: Option<String>,
    ) -> Self {
        let mut endpoint = openai::endpoint(base_url);
        endpoint.bearer_token = Some(api_key.into());
        Self(Target::OpenAi {
            endpoint: Box::new(endpoint),
            model_id: model_id.into(),
        })
    }

    /// Uses the already resolved endpoint, model metadata and request choices of an account.
    pub fn from_route(route: ResolvedModelRoute) -> Self {
        Self(Target::Resolved(Box::new(route)))
    }

    /// Resolves the model target without consulting mutable account configuration.
    pub fn resolve(&self) -> Result<ResolvedModelRoute, PureError> {
        let (endpoint, model_id) = match &self.0 {
            Target::OpenAi { endpoint, model_id } => (endpoint, model_id),
            Target::Resolved(route) => return Ok(route.as_ref().clone()),
        };
        if model_id.trim().is_empty() {
            return Err(PureError::ConfigError("model ID cannot be empty".into()));
        }
        if endpoint
            .bearer_token
            .as_deref()
            .is_none_or(|key| key.trim().is_empty())
        {
            return Err(PureError::ConfigError(
                "OpenAI API key cannot be empty".into(),
            ));
        }
        let mut model = ModelDefinition::compatible(model_id);
        model
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        let context = model.resolve_context(None, AutoCompactDefaultPolicy::Bundled);
        Ok(ResolvedModelRoute {
            pricing_mode: PricingMode::Catalog,
            role: AgentRoleId::new("agent")?,
            account_id: AccountId::new("openai")?,
            endpoint: endpoint.as_ref().clone(),
            model,
            context,
            effort: None,
            service_tier: None,
        })
    }

    pub(super) fn build(self, hosted_tools: Vec<HostedTool>) -> Result<ThreadModel, PureError> {
        let route = self.resolve()?;
        Ok(
            ThreadModel::new(from_route(&route)?, route.reasoning_config())
                .with_hosted_tools(hosted_tools),
        )
    }
}

impl From<ResolvedModelRoute> for ModelTarget {
    fn from(route: ResolvedModelRoute) -> Self {
        Self::from_route(route)
    }
}
