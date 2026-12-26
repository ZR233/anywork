use super::*;

#[test]
fn wrong_minimax_key_blocks_execution_but_not_history_binding() -> Result<()> {
    let mut config = pl_studio_config::desired::StudioConfig::default_config()?;
    let template = pl_model::config::builtin_account_catalog()?
        .templates
        .into_iter()
        .find(|template| template.id.as_str() == "minimax-cn-m-plan")
        .context("MiniMax China M Plan template")?;
    let account_id = AccountId::new("minimax-history")?;
    let mut account = template.account;
    account.bearer_token = Some("sk-api-test-wrong-mini-max-template".into());
    config.models.accounts.insert(account_id.clone(), account);
    let selector = ModelRouteConfig {
        account_id,
        model_id: template.suggested_model_id,
        effort: None,
    };
    let role = pl_studio_config::desired::root_agent_route_id();
    assert!(
        config
            .models
            .resolve_route(role.clone(), &selector)
            .is_err()
    );

    let placeholder = unavailable_placeholder(&config, role, &selector)?;
    assert_eq!(placeholder.account_id, selector.account_id);
    assert_eq!(placeholder.model.spec.metadata.model_id, selector.model_id);
    assert_eq!(placeholder.endpoint.protocol.as_str(), "minimax");
    assert!(placeholder.endpoint.base_url.is_empty());
    assert!(placeholder.endpoint.bearer_token.is_none());
    assert!(placeholder.endpoint.authorization.is_none());
    Ok(())
}

/// 恢复 child 只消费冻结 Profile：缺失时明确失败，不读当前 catalog，也不改已有事实。
#[test]
fn missing_frozen_child_profile_fails_without_writing_anything() -> Result<()> {
    let mut state = ThreadSnapshot::default();
    state.extensions.insert(
        "studio.workspace".into(),
        ExtensionRecord {
            revision: 2,
            payload: OpaquePayload::new("pl.studio.workspace", 1, "\"receipt\"")?,
        },
    );
    let before = serde_json::to_vec(&state)?;
    assert!(
        saved_profile(&state)?.is_none(),
        "该 checkpoint 没有冻结 Profile"
    );
    let error =
        required_saved_profile(&state, "child-missing").expect_err("缺冻结 Profile 必须失败");
    assert!(
        error.to_string().contains("has no frozen Agent Profile"),
        "{error}"
    );
    assert_eq!(serde_json::to_vec(&state)?, before);
    assert!(!state.extensions.contains_key(AGENT_PROFILE_EXTENSION));
    Ok(())
}
