//! Account 设置编辑：把 wire 层的 account/model/role 更新解析为配置编辑对象。

use crate::{
    AccountAuthenticationIntent, AccountAuthenticationMethod, AccountModelAutoCompactUpdate,
    AccountModelConnectionUpdate, AccountModelUpdate, AccountSecretUpdate, AccountSettingsUpdate,
    StudioError,
};
use anyhow::Result;
use pl_model::protocol::{ConnectionMode, WireApi};

use crate::config_editor::{AccountEdit, AccountModelEdit};
use pl_model::config::AccountTemplateId;
use pl_model::protocol::ProtocolId;

pub(super) fn account_configuration(
    mut input: AccountSettingsUpdate,
    current: &crate::StudioConfig,
    credential: Option<super::super::chatgpt_auth::LoginClaim>,
    runtime: &crate::config::ConfigRuntime,
) -> Result<crate::StudioConfig> {
    let id = pl_model::config::AccountId::new(&input.account_id)?;
    let mut baseline = current.clone();
    let old = current.models.accounts.get(&id);
    let intent = input.authentication.clone();
    if matches!(intent, AccountAuthenticationIntent::Keep)
        && old.is_some_and(|account| account.authentication == AccountAuthenticationMethod::ChatGpt)
        && !matches!(input.secret, AccountSecretUpdate::Preserve)
    {
        return Err(invalid_settings_argument(
            "Select API authentication before changing an API key",
        ));
    }
    if matches!(intent, AccountAuthenticationIntent::ChatGpt { .. }) {
        if input.base_url.trim_end_matches('/') != pl_model_auth::chatgpt::CHATGPT_RESOURCE {
            return Err(invalid_settings_argument(
                "ChatGPT authentication requires the official OpenAI resource",
            ));
        }
        input.base_url = pl_model_auth::chatgpt::CHATGPT_RESOURCE.into();
        input.secret = AccountSecretUpdate::Preserve;
    }
    if !matches!(intent, AccountAuthenticationIntent::Keep)
        && let Some(account) = baseline.models.accounts.get_mut(&id)
    {
        if account.authentication == AccountAuthenticationMethod::ChatGpt
            || matches!(intent, AccountAuthenticationIntent::ChatGpt { .. })
        {
            account.bearer_token = None;
            account.bearer_token_env = None;
        }
        account.authentication = AccountAuthenticationMethod::ApiKey;
        account.chatgpt_needs_migration = false;
        account.chatgpt_account = None;
        account.chatgpt_credentials = None;
        account.chatgpt_session = None;
    }
    let edit = account_edit(input, &baseline)?;
    let mut next = edit.to_single_config(&baseline, runtime.agents())?;
    if matches!(intent, AccountAuthenticationIntent::ChatGpt { .. }) {
        let claim =
            credential.ok_or_else(|| invalid_settings_argument("ChatGPT login is not eligible"))?;
        let current_revision =
            runtime.account_configuration_revision(&crate::AccountIdentity::Native {
                account_id: id.to_string(),
            })?;
        if claim.account_revision != current_revision {
            return Err(invalid_settings_argument(
                "Account changed since ChatGPT login started",
            ));
        }
        let record = claim.record;
        record.validate()?;
        let info = record.account.as_ref().ok_or_else(|| {
            invalid_settings_argument("ChatGPT registration identity has not been verified")
        })?;
        if old
            .filter(|account| !account.chatgpt_needs_migration)
            .and_then(|account| account.chatgpt_account.as_ref())
            .is_some_and(|previous| {
                previous.issuer != info.issuer
                    || previous.subject != info.subject
                    || previous.issued_client_id != info.issued_client_id
            })
        {
            return Err(invalid_settings_argument(
                "ChatGPT reauthorization identity changed",
            ));
        }
        let account = next
            .models
            .accounts
            .get_mut(&id)
            .expect("account edit inserted target");
        account.authentication = AccountAuthenticationMethod::ChatGpt;
        account.chatgpt_needs_migration = false;
        account.base_url = pl_model_auth::chatgpt::CHATGPT_RESOURCE.into();
        account.chatgpt_account = Some(info.clone());
        account.chatgpt_session = Some(runtime.chatgpt_session(id.as_str(), &record)?);
        account.chatgpt_credentials = Some(record);
        account.bearer_token = None;
        account.bearer_token_env = None;
    }
    if let Some(account) = next.models.accounts.get(&id) {
        account.validate_remote_compaction_policy(account.remote_compaction_policy)?;
    }
    next.validate_declarations(|| crate::config::system_profile_ids(runtime.agents()))?;
    Ok(next)
}

pub(super) fn account_edit(
    input: AccountSettingsUpdate,
    current: &crate::StudioConfig,
) -> Result<AccountEdit> {
    let template = input
        .template_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(AccountTemplateId::new)
        .transpose()
        .map_err(|_| invalid_settings_argument("Invalid account template id"))?;
    let protocol = input
        .protocol
        .trim()
        .parse::<ProtocolId>()
        .map_err(|_| invalid_settings_argument("Invalid account protocol"))?;
    let account_id = input.account_id.trim();
    let current_account_id = pl_model::config::AccountId::new(account_id)?;
    let current_policy = current
        .models
        .accounts
        .get(&current_account_id)
        .map(|account| account.remote_compaction_policy)
        .unwrap_or_default();
    let current_token = current
        .models
        .accounts
        .get(&pl_model::config::AccountId::new(account_id)?)
        .and_then(|account| account.bearer_token.clone());
    let bearer_token = match input.secret {
        AccountSecretUpdate::Preserve => current_token,
        AccountSecretUpdate::Replace { value } => {
            let value = value.trim();
            if value.is_empty() {
                current_token
            } else {
                Some(value.to_string())
            }
        }
        AccountSecretUpdate::Clear => None,
    };
    Ok(AccountEdit {
        key: input.account_id,
        template,
        protocol,
        name: input.name,
        base_url: Some(input.base_url),
        bearer_token,
        initial_billing_policy: input.initial_billing_policy.clone(),
        remote_compaction_policy: input.remote_compaction_policy.unwrap_or(current_policy),
        custom_models: input
            .custom_models
            .into_iter()
            .map(account_model_edit)
            .collect::<Result<Vec<_>>>()?,
        model_connection_modes: model_connection_modes(input.model_connection_modes)?,
        model_auto_compact_limits: model_auto_compact_limits(input.model_auto_compact_limits)?,
    })
}

fn account_model_edit(input: AccountModelUpdate) -> Result<AccountModelEdit> {
    Ok(AccountModelEdit {
        model_id: input.model_id,
        display_name: input.display_name,
        protocol: parse_account_protocol(&input.wire_api)?,
        context_window: input.context_window,
        max_output_tokens: input.max_output_tokens,
    })
}

fn model_connection_modes(
    inputs: Vec<AccountModelConnectionUpdate>,
) -> Result<std::collections::BTreeMap<String, ConnectionMode>> {
    let mut modes = std::collections::BTreeMap::new();
    for input in inputs {
        let model_id = input.model_id.trim();
        if model_id.is_empty() {
            return Err(invalid_settings_argument(
                "Model connection model_id must not be empty",
            ));
        }
        if modes
            .insert(
                model_id.to_string(),
                parse_account_connection_mode(&input.connection_mode)?,
            )
            .is_some()
        {
            return Err(invalid_settings_argument("Duplicate model connection mode"));
        }
    }
    Ok(modes)
}

fn model_auto_compact_limits(
    inputs: Vec<AccountModelAutoCompactUpdate>,
) -> Result<std::collections::BTreeMap<String, u64>> {
    let mut limits = std::collections::BTreeMap::new();
    for input in inputs {
        let model_id = input.model_id.trim();
        if model_id.is_empty() {
            return Err(invalid_settings_argument(
                "Model auto compact model_id must not be empty",
            ));
        }
        if input.limit == 0 {
            return Err(invalid_settings_argument(
                "Model auto compact limit must be a positive integer",
            ));
        }
        if limits.insert(model_id.to_string(), input.limit).is_some() {
            return Err(invalid_settings_argument(
                "Duplicate model auto compact limit",
            ));
        }
    }
    Ok(limits)
}

fn parse_account_protocol(value: &str) -> Result<WireApi> {
    match value.trim() {
        "responses" => Ok(WireApi::Responses),
        "chat_completions" => Ok(WireApi::ChatCompletions),
        "gemini_generate_content" => Ok(WireApi::GeminiGenerateContent),
        _ => Err(invalid_settings_argument("Unsupported model wire protocol")),
    }
}

fn parse_account_connection_mode(value: &str) -> Result<ConnectionMode> {
    match value.trim() {
        "web_socket" => Ok(ConnectionMode::WebSocket),
        "http" => Ok(ConnectionMode::Http),
        _ => Err(invalid_settings_argument(
            "Unsupported model connection mode",
        )),
    }
}

pub(super) fn invalid_settings_argument(message: &'static str) -> anyhow::Error {
    anyhow::Error::new(StudioError::invalid_argument(message))
}
