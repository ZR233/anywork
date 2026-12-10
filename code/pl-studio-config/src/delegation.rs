//! 子 Agent 模型路由解析。
//!
//! 配置域解析配置声明与模型路由的一致性；派发不可变性与产品准入仍由产品层持有。

use pl_model::config::{AccountId, AgentRoleId, ModelRouteConfig, ReasoningEffort};
use pl_protocol::{PureError, Result};
use pl_studio_protocol::prelude::{AgentBinding, AgentProfile};

use crate::desired::StudioConfig;

/// 当前 Native Profile 的子模型路由。
pub fn resolve_current_child_route(
    config: &StudioConfig,
    profile: &AgentProfile,
) -> Result<pl_model::config::ResolvedModelRoute> {
    let AgentBinding::Native(native) = &profile.binding else {
        return Err(PureError::ConfigError(
            "ACP profiles do not use the Native child model route".into(),
        ));
    };
    let route = native
        .route
        .as_ref()
        .ok_or_else(|| PureError::ConfigError("child Native Profile has no model route".into()))?;
    resolve_child_selection(
        config,
        AgentRoleId::new(profile.definition.definition_id.clone())?,
        &ModelRouteConfig {
            account_id: AccountId::new(route.account_id.clone())?,
            model_id: route.model_id.clone(),
            effort: route.effort.clone().map(ReasoningEffort::new),
        },
    )
}

/// 配置声明的子模型选择；凭据只做本地检查，不发起网络探测。
pub fn resolve_child_selection(
    config: &StudioConfig,
    role: AgentRoleId,
    selector: &ModelRouteConfig,
) -> Result<pl_model::config::ResolvedModelRoute> {
    let route = config.models.resolve_route(role, selector)?;
    validate_credential(&route)?;
    if !route.model.extra.capabilities.tools.function_calling {
        return Err(PureError::ConfigError(
            "child model requires tool calling".into(),
        ));
    }
    Ok(route)
}

/// 模型账号凭据可用性；OpenAI 兼容端点允许无凭据本地访问。
pub fn validate_credential(route: &pl_model::config::ResolvedModelRoute) -> Result<()> {
    if route.endpoint.protocol != pl_model::protocol::providers::openai::COMPATIBLE_ID
        && route.endpoint.authorization.is_none()
        && route
            .endpoint
            .bearer_token
            .as_deref()
            .is_none_or(|token| token.trim().is_empty())
    {
        return Err(PureError::ConfigError(
            "model account credential is unavailable".into(),
        ));
    }
    Ok(())
}
