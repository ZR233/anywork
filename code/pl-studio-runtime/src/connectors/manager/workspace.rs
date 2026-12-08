//! Bot-owned execution roots; historical session storage retains its canonical identity.
use super::{ConnectorManager, config::BotConfigFile};
use crate::connectors::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};

impl ConnectorManager {
    pub(crate) fn model_selector(
        &self,
        config: &BotConfigFile,
    ) -> Result<pl_model::config::ModelRouteConfig, FeishuError> {
        let route = match &config.model_route {
            Some(route) => route.clone(),
            None => self.default_model_route()?,
        };
        Ok(pl_model::config::ModelRouteConfig {
            account_id: pl_model::config::AccountId::new(route.account_id)
                .map_err(workspace_error)?,
            model_id: route.model_id,
            effort: route.effort.map(pl_model::config::ReasoningEffort::new),
        })
    }
}

fn workspace_error(error: impl std::fmt::Display) -> FeishuError {
    FeishuError::new(
        FeishuErrorKind::Unavailable,
        format!("bot workspace: {error}"),
        true,
        None,
    )
}
