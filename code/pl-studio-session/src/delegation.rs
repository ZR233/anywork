//! Immutable dispatch provenance. The selected child route belongs only to its saved Profile.
use any_agent::{context::OpaquePayload, thread::ThreadSnapshot};
use anyhow::{Result, ensure};
use pl_studio_protocol::{DelegationMode, DelegationPreference, DelegationSettings};

pub const EXTENSION: &str = "studio.delegation";
const FORMAT: &str = "pl.studio.delegation";

pub fn encode(selection: DelegationSettings) -> Result<OpaquePayload> {
    Ok(OpaquePayload::new(
        FORMAT,
        1,
        serde_json::to_string(&selection)?,
    )?)
}

pub fn saved(state: &ThreadSnapshot) -> Result<Option<DelegationSettings>> {
    state
        .extensions
        .get(EXTENSION)
        .map(|record| decode(&record.payload))
        .transpose()
}

pub fn decode(payload: &OpaquePayload) -> Result<DelegationSettings> {
    ensure!(
        payload.format() == FORMAT && payload.version() == 1,
        "unsupported saved delegation encoding"
    );
    Ok(serde_json::from_str(payload.content())?)
}

pub fn profile_model(
    profile: &pl_studio_protocol::AgentProfileSnapshot,
) -> pl_studio_protocol::NewThreadModelRoute {
    pl_studio_protocol::NewThreadModelRoute {
        account_id: profile.account_id.clone(),
        model_id: profile.model_id.clone(),
        effort: profile.effort.clone(),
    }
}

pub fn disabled_selection_error(
    disabled: pl_model::config::ModelSelectionDisabled,
) -> crate::StudioError {
    use pl_model::config::ModelSelectionDisabled;
    let (reason, message) = match disabled {
        ModelSelectionDisabled::Account => (
            crate::StudioErrorReason::NativeAccountDisabled,
            "Native model account is disabled",
        ),
        ModelSelectionDisabled::Model => (
            crate::StudioErrorReason::NativeModelDisabled,
            "Native model is disabled",
        ),
    };
    crate::StudioError::new(crate::StudioErrorCode::Unavailable, message, false)
        .with_reason(reason, serde_json::json!({}))
}

/// Product admission uses the model owner's canonical selection, effort and connection rules.
/// Credentials are checked without a network probe; OpenAI-compatible accounts explicitly allow
/// credential-free local endpoints. All child query/spawn/continuation paths use this result.
pub fn resolve_child_route(
    config: &pl_studio_config::desired::StudioConfig,
    profile: &pl_studio_protocol::AgentProfileSnapshot,
) -> pl_protocol::Result<pl_model::config::ResolvedModelRoute> {
    resolve_child_selection(
        config,
        pl_model::config::AgentRoleId::new(profile.profile_id.clone())?,
        &crate::model_route::profile_route(profile)
            .map_err(|error| pl_protocol::PureError::ConfigError(error.to_string()))?,
    )
}

// 子 Agent 模型路由解析由配置域持有；产品层只保留派发不可变性与提示词。
pub use pl_studio_config::delegation::{resolve_child_selection, validate_credential};

/// 自动委派偏好的正文；固定 Profile 委派不追加任何偏好提示词。
///
/// 偏好正文由内置指令资源的所有者解析后传入，Session 不持有静态副本；
/// `resolve` 只在确实需要追加偏好时才被调用。
pub fn preference_prompt(
    selection: DelegationSettings,
    resolve: impl FnOnce(DelegationPreference) -> String,
) -> Option<String> {
    if selection.mode == DelegationMode::Profile {
        return None;
    }
    Some(resolve(selection.preference))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_model::config::{AccountConfig, AccountId, ModelRouteConfig, ReasoningEffort};
    use pl_model_auth::chatgpt::{
        ChatGptAuthError, ChatGptCredentialRecord, ChatGptCredentialState,
        ChatGptCredentialStorage, ChatGptSession,
    };
    use pl_studio_protocol::{AccountAuthenticationMethod, ChatGptAccountInfo};
    use std::sync::Arc;

    struct NoCredentialIo;

    impl ChatGptCredentialStorage for NoCredentialIo {
        fn load(&self) -> std::result::Result<ChatGptCredentialRecord, ChatGptAuthError> {
            panic!("route admission must not load ChatGPT credentials");
        }

        fn persist(
            &self,
            _: &str,
            _: &ChatGptCredentialRecord,
        ) -> std::result::Result<(), ChatGptAuthError> {
            panic!("route admission must not persist ChatGPT credentials");
        }
    }

    fn native_selection() -> Result<(pl_studio_config::desired::StudioConfig, ModelRouteConfig)> {
        let mut config = pl_studio_config::desired::StudioConfig::default_config()?;
        let account = pl_model::config::builtin_account_catalog()?
            .templates
            .into_iter()
            .find(|template| template.id.as_str() == "openai")
            .expect("bundled OpenAI account")
            .account;
        let selector = ModelRouteConfig {
            account_id: AccountId::new("credential-admission")?,
            model_id: "gpt-6-luna".into(),
            effort: Some(ReasoningEffort::new("low")),
        };
        config.models.accounts.clear();
        config
            .models
            .accounts
            .insert(selector.account_id.clone(), account);
        Ok((config, selector))
    }

    fn resolve(
        config: &pl_studio_config::desired::StudioConfig,
        selector: &ModelRouteConfig,
    ) -> pl_protocol::Result<pl_model::config::ResolvedModelRoute> {
        resolve_child_selection(config, pl_studio_config::root_agent_route_id(), selector)
    }

    #[test]
    fn shared_route_admission_accepts_chatgpt_without_reading_credentials() -> Result<()> {
        let (mut config, selector) = native_selection()?;
        let record = ChatGptCredentialRecord {
            schema_version: 2,
            credential_generation: "admission-generation".into(),
            issued_client_id: "admission-issued-client".into(),
            account: Some(ChatGptAccountInfo {
                issuer: "https://auth.openai.com".into(),
                subject: "admission-subject".into(),
                issued_client_id: "admission-issued-client".into(),
                email: None,
                granted_scopes: vec!["chatgpt.tokens.use.direct".into()],
            }),
            state: ChatGptCredentialState::Connected,
            ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            access_token: Some("synthetic-access".into()),
            refresh_token: Some("synthetic-refresh".into()),
            id_token: Some("synthetic-id".into()),
            expires_at: Some(1),
            earliest_refresh_at: None,
            refresh_in_flight: true,
        };
        let temp = tempfile::tempdir()?;
        let session = ChatGptSession::new(
            &record,
            Arc::new(NoCredentialIo),
            temp.path().join("must-not-lock"),
        )?;
        let account = config
            .models
            .accounts
            .get_mut(&selector.account_id)
            .unwrap();
        // Collect the bundled model before switching to a subscription account: a subscription
        // may only use slugs from a successful official catalog observation.
        let subscription_transport = pl_model::model::ModelTransportProfile::responses_http();
        let models: Vec<_> = account
            .effective_catalog(None)?
            .into_iter()
            .map(|entry| entry.model)
            .filter(|model| model.spec.metadata.model_id == selector.model_id)
            .map(|mut model| {
                model
                    .spec
                    .binding
                    .set_transport(subscription_transport.clone());
                model
            })
            .collect();
        assert!(
            !models.is_empty(),
            "bundled model must exist for the fixture"
        );
        account.authentication = AccountAuthenticationMethod::ChatGpt;
        account.chatgpt_account = record.account.clone();
        account.chatgpt_session = Some(session.clone());
        account.bearer_token = None;
        account.bearer_token_env = None;
        let identity = pl_model::protocol::discovery::ModelCatalogQuery::for_account(account)?
            .identity()
            .to_owned();
        account.set_chatgpt_catalog_overlay(&identity, models)?;
        account.commit_chatgpt_catalog_overlay()?;

        let route = resolve(&config, &selector)?;
        assert!(route.endpoint.bearer_token.is_none());
        assert_eq!(
            route
                .endpoint
                .authorization
                .as_ref()
                .map(|auth| auth.registration_id()),
            Some(session.registration_id()),
        );
        assert!(!temp.path().join("must-not-lock").exists());
        // Admission recognizes the capability; only request preparation decides whether this
        // deliberately expired/in-flight session can produce a token. Even revocation is not
        // resolved by this synchronous gate.
        session.revoke_local();
        resolve(&config, &selector)?;
        Ok(())
    }

    #[test]
    fn shared_route_admission_preserves_api_credential_requirements() -> Result<()> {
        let (mut config, selector) = native_selection()?;
        for token in [None, Some(""), Some(" \t"), Some("synthetic-api-key")] {
            let account = config
                .models
                .accounts
                .get_mut(&selector.account_id)
                .unwrap();
            account.bearer_token_env = None;
            account.bearer_token = token.map(str::to_owned);
            let result = resolve(&config, &selector);
            if token.is_some_and(|token| !token.trim().is_empty()) {
                result?;
            } else {
                assert!(matches!(
                    result,
                    Err(pl_protocol::PureError::ConfigError(_))
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn shared_route_admission_keeps_local_compatible_accounts_credential_free() -> Result<()> {
        let (mut config, mut selector) = native_selection()?;
        selector.model_id = "local-model".into();
        selector.effort = None;
        config.models.accounts.insert(
            selector.account_id.clone(),
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "Local admission fixture",
                    "http://127.0.0.1:1",
                ),
                vec![pl_model::model::CatalogModel::compatible(
                    &selector.model_id,
                )],
            ),
        );
        let route = resolve(&config, &selector)?;
        assert!(route.endpoint.bearer_token.is_none());
        assert!(route.endpoint.authorization.is_none());
        Ok(())
    }
}
