use super::{AccountId, AccountModelKey, AgentRoleId, ReasoningEffort};
use crate::{model::CatalogModel, protocol::ProtocolEndpoint};
use serde::{Deserialize, Serialize};

/// Account-owned intent for native remote context compaction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteCompactionPolicy {
    #[default]
    Auto,
    Enabled,
    Disabled,
}

impl RemoteCompactionPolicy {
    pub fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

/// The one resolved execution choice bound to a model route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedCompactionMode {
    TextSummary,
    NativeRemoteV2,
}

/// Resolves policy once from the wire API and validated service declaration.
pub fn resolve_compaction_mode(
    policy: RemoteCompactionPolicy,
    wire_api: crate::protocol::WireApi,
    service_supports_remote: bool,
) -> ResolvedCompactionMode {
    if wire_api != crate::protocol::WireApi::Responses {
        return ResolvedCompactionMode::TextSummary;
    }
    match policy {
        RemoteCompactionPolicy::Disabled => ResolvedCompactionMode::TextSummary,
        RemoteCompactionPolicy::Enabled => ResolvedCompactionMode::NativeRemoteV2,
        RemoteCompactionPolicy::Auto if service_supports_remote => {
            ResolvedCompactionMode::NativeRemoteV2
        }
        RemoteCompactionPolicy::Auto => ResolvedCompactionMode::TextSummary,
    }
}
/// 完成引用校验后可直接创建模型 account 的角色路由。
#[derive(Debug, Clone)]
pub struct ResolvedModelRoute {
    pub billing_context: crate::model::BillingContext,
    pub role: AgentRoleId,
    pub account_id: AccountId,
    pub endpoint: ProtocolEndpoint,
    pub model: CatalogModel,
    pub context: crate::model::ModelContextResolution,
    pub effort: Option<ReasoningEffort>,
    pub service_tier: Option<String>,
    pub remote_compaction_policy: RemoteCompactionPolicy,
    /// Explicit account override for both progress phases; None uses 120s / 300s.
    pub response_idle_timeout: Option<std::time::Duration>,
    pub compaction_mode: ResolvedCompactionMode,
}

impl ResolvedModelRoute {
    /// Freezes an explicit catalog service tier. `None` leaves the choice to the endpoint.
    ///
    /// # Errors
    /// Rejects an ID outside this model's catalog or an invalid wire assignment.
    pub fn with_service_tier(mut self, requested: Option<&str>) -> pl_protocol::Result<Self> {
        crate::service_tiers::validate(&self.model.spec, requested)?;
        self.service_tier = requested.map(str::to_owned);
        self.billing_context.service_tier = self.service_tier.clone();
        Ok(self)
    }

    /// 返回该已解析路由的稳定目录身份。
    pub fn key(&self) -> AccountModelKey {
        AccountModelKey {
            account_id: self.account_id.as_str().to_owned(),
            model_id: self.model.spec.metadata.model_id.clone(),
        }
    }

    /// Interprets this route's reasoning choice once for model request preparation.
    pub fn reasoning_config(&self) -> Option<crate::completion::ReasoningConfig> {
        self.effort
            .as_ref()
            .map(|effort| crate::completion::ReasoningConfig {
                effort: Some(effort.as_str().to_owned()),
                summary: Some(if effort.is_none() {
                    crate::completion::ReasoningSummary::Disabled
                } else {
                    crate::completion::ReasoningSummary::Enabled
                }),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RemoteCompactionPolicy as Policy, ResolvedCompactionMode as Mode, resolve_compaction_mode,
    };
    use crate::protocol::WireApi;

    #[test]
    fn compaction_mode_table_uses_policy_wire_and_declared_capability() {
        let cases = [
            (Policy::Auto, WireApi::Responses, true, Mode::NativeRemoteV2),
            (Policy::Auto, WireApi::Responses, false, Mode::TextSummary),
            (
                Policy::Enabled,
                WireApi::Responses,
                false,
                Mode::NativeRemoteV2,
            ),
            (
                Policy::Disabled,
                WireApi::Responses,
                true,
                Mode::TextSummary,
            ),
            (
                Policy::Enabled,
                WireApi::ChatCompletions,
                true,
                Mode::TextSummary,
            ),
            (
                Policy::Auto,
                WireApi::ChatCompletions,
                true,
                Mode::TextSummary,
            ),
        ];

        for (policy, wire, capability, expected) in cases {
            assert_eq!(resolve_compaction_mode(policy, wire, capability), expected);
        }
    }

    #[test]
    fn remote_compaction_policy_uses_snake_case_and_defaults_to_auto() {
        assert_eq!(Policy::default(), Policy::Auto);
        assert_eq!(serde_json::to_string(&Policy::Auto).unwrap(), "\"auto\"");
        assert_eq!(
            serde_json::to_string(&Policy::Enabled).unwrap(),
            "\"enabled\""
        );
        assert_eq!(
            serde_json::from_str::<Policy>("\"disabled\"").unwrap(),
            Policy::Disabled
        );
    }
}
