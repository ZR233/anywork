use crate::api::studio::types::{
    AccountModelInput, AccountSecretInput, AccountSettingsInput, BridgeAccountSettingsDto,
    BridgeCustomModelSettingsDto, BridgeDeepSeekWebSearchSettingsDto, BridgeGeneralSettingsDto,
    BridgeInstructionsSettingsDto, BridgeModeModelSettingsDto, BridgeModelAutoCompactSettingsDto,
    BridgeModelCatalogAccountDto, BridgeModelCatalogSnapshotDto, BridgeModelConnectionSettingsDto,
    BridgeRoleSettingsDto, BridgeSettingsConfigSnapshotDto, BridgeSettingsStateResponse,
    BridgeSkillsSettingsDto, BridgeSpeechOptionDto, BridgeStudioSettingsDto,
    BridgeWebSearchSettingsDto,
};

impl From<AccountSecretInput> for pl_studio_runtime::AccountSecretUpdate {
    fn from(value: AccountSecretInput) -> Self {
        match value {
            AccountSecretInput::Preserve => Self::Preserve,
            AccountSecretInput::Replace { value } => Self::Replace { value },
            AccountSecretInput::Clear => Self::Clear,
        }
    }
}

impl From<AccountModelInput> for pl_studio_runtime::AccountModelUpdate {
    fn from(value: AccountModelInput) -> Self {
        Self {
            model_id: value.model_id,
            display_name: value.display_name,
            wire_api: value.wire_api,
            context_window: value.context_window,
            max_output_tokens: value.max_output_tokens,
        }
    }
}

pub(crate) fn bridge_settings_snapshot(
    snapshot: pl_studio_runtime::SettingsStateResponse,
) -> BridgeSettingsStateResponse {
    BridgeSettingsStateResponse {
        config: bridge_settings_config_snapshot(snapshot.config),
        catalog: bridge_model_catalog_snapshot(snapshot.catalog),
    }
}

pub(crate) fn bridge_settings_config_snapshot(
    snapshot: pl_studio_runtime::SettingsConfigSnapshot,
) -> BridgeSettingsConfigSnapshotDto {
    BridgeSettingsConfigSnapshotDto {
        revision: snapshot.revision,
        updated_at: snapshot.updated_at,
        settings: bridge_settings(snapshot.settings),
    }
}

pub(crate) fn bridge_model_catalog_snapshot(
    snapshot: pl_studio_runtime::ModelCatalogSnapshot,
) -> BridgeModelCatalogSnapshotDto {
    BridgeModelCatalogSnapshotDto {
        revision: snapshot.revision,
        updated_at: snapshot.updated_at,
        accounts: snapshot
            .accounts
            .into_iter()
            .map(bridge_model_catalog_account)
            .collect(),
    }
}

pub(crate) fn bridge_model_catalog_account(
    account: pl_studio_runtime::StudioAccountModelCatalog,
) -> BridgeModelCatalogAccountDto {
    BridgeModelCatalogAccountDto {
        account_id: account.account_id,
        effective_models: account
            .effective_models
            .into_iter()
            .map(Into::into)
            .collect(),
        model_catalog: account.model_catalog.into(),
    }
}

pub(crate) fn bridge_settings(
    settings: pl_studio_runtime::StudioSettings,
) -> BridgeStudioSettingsDto {
    BridgeStudioSettingsDto {
        default_account_id: settings.default_account_id,
        accounts: settings
            .accounts
            .into_iter()
            .map(bridge_account_settings)
            .collect(),
        acp_accounts: settings
            .acp_accounts
            .into_iter()
            .map(super::acp::bridge_acp_account_settings)
            .collect(),
        mode_model_routes: settings
            .mode_model_routes
            .into_iter()
            .map(|route| BridgeModeModelSettingsDto {
                mode_id: route.mode_id,
                account_id: route.account_id,
                model_id: route.model_id,
                effort: route.effort,
            })
            .collect(),
        roles: settings
            .roles
            .into_iter()
            .map(|role| BridgeRoleSettingsDto {
                key: role.key,
                account_id: role.account_id,
                model_id: role.model_id,
                effort: role.effort,
            })
            .collect(),
        permission_mode: settings.permission_mode,
        instructions: BridgeInstructionsSettingsDto {
            base_override: settings.instructions.base_override,
            developer: settings.instructions.developer,
            user: settings.instructions.user,
            project_doc_max_bytes: settings.instructions.project_doc_max_bytes,
            project_doc_fallback_filenames: settings.instructions.project_doc_fallback_filenames,
        },
        skills: BridgeSkillsSettingsDto {
            enabled: settings.skills.enabled,
            auto_learn: settings.skills.auto_learn,
            system_enabled: settings.skills.system_enabled,
            project_dir: settings.skills.project_dir,
            external_dirs: settings.skills.external_dirs,
            disabled: settings.skills.disabled,
            auto_learn_min_tool_calls: settings.skills.auto_learn_min_tool_calls,
        },
        general: bridge_general_settings(settings.general),
        delegation: super::super::types::BridgeDelegationSettings {
            mode: settings.delegation.mode.into(),
            preference: settings.delegation.preference.into(),
        },
        web_search: bridge_web_search_settings(settings.web_search),
        deepseek_web_search: bridge_deepseek_web_search_settings(settings.deepseek_web_search),
    }
}

pub(crate) fn bridge_account_settings(
    account: pl_studio_runtime::StudioAccountSettings,
) -> BridgeAccountSettingsDto {
    BridgeAccountSettingsDto {
        enabled: account.enabled,
        authentication: account.authentication.into(),
        remote_compaction_policy: account.remote_compaction_policy.into(),
        response_idle_timeout_secs: account.response_idle_timeout_secs,
        has_responses_models: account.has_responses_models,
        chatgpt_account: account.chatgpt_account.map(Into::into),
        chatgpt_connection: account.chatgpt_connection.map(Into::into),
        billing_kind: account.billing_kind.into(),
        billing_policy: account.billing_policy.into(),
        inferred_billing_policy: account.inferred_billing_policy.into(),
        billing_policy_override: account.billing_policy_override.map(Into::into),
        model_enabled_overrides: account.model_enabled_overrides.into_iter().collect(),
        account_id: account.account_id,
        template_id: account.template_id,
        protocol: account.protocol,
        name: account.name,
        base_url: account.base_url,
        has_bearer_token: account.has_bearer_token,
        usage_query_revision: account.usage_query_revision,
        credential_required: account.credential_required,
        capability_source: account.capability_source,
        hosted_web_search: account.hosted_web_search,
        hosted_web_search_dialect: account.hosted_web_search_dialect,
        standalone_web_search: account.standalone_web_search,
        prompt_cache_dialect: account.prompt_cache_dialect,
        responses_programmatic_tool_calling: account.responses_programmatic_tool_calling,
        default_model_id: account.default_model_id,
        custom_models: account
            .custom_models
            .into_iter()
            .map(bridge_custom_model_settings)
            .collect(),
        model_connection_modes: account
            .model_connection_modes
            .into_iter()
            .map(|mode| BridgeModelConnectionSettingsDto {
                model_id: mode.model_id,
                connection_mode: mode.connection_mode,
            })
            .collect(),
        model_auto_compact_limits: account
            .model_auto_compact_limits
            .into_iter()
            .map(|limit| BridgeModelAutoCompactSettingsDto {
                model_id: limit.model_id,
                override_limit: limit.override_limit,
            })
            .collect(),
        catalog_id: account.catalog_id,
    }
}

fn bridge_custom_model_settings(
    model: pl_studio_runtime::StudioCustomModelSettings,
) -> BridgeCustomModelSettingsDto {
    BridgeCustomModelSettingsDto {
        input_capabilities: model
            .input_capabilities
            .into_iter()
            .map(Into::into)
            .collect(),
        context_window: model.context_window,
        max_output_tokens: model.max_output_tokens,
        model_id: model.model_id,
        display_name: model.display_name,
        reasoning_efforts: model.reasoning_efforts,
        base_instructions: model.base_instructions,
        wire_api: model.wire_api,
        supported_connection_modes: model.supported_connection_modes,
        default_connection_mode: model.default_connection_mode,
    }
}

fn bridge_general_settings(
    settings: pl_studio_runtime::StudioGeneralSettings,
) -> BridgeGeneralSettingsDto {
    BridgeGeneralSettingsDto {
        language: settings.language.into(),
        follow_active_turn: settings.follow_active_turn,
        speech_input_account_id: settings.speech_input_account_id,
        read_aloud_account_id: settings.read_aloud_account_id,
        read_aloud_voice: settings.read_aloud_voice.as_str().to_owned(),
        interaction_sound: settings.interaction_sound,
        keep_screen_awake: settings.keep_screen_awake,
        speech_input_options: settings
            .speech_input_options
            .into_iter()
            .map(bridge_speech_option)
            .collect(),
        read_aloud_options: settings
            .read_aloud_options
            .into_iter()
            .map(bridge_speech_option)
            .collect(),
        compact_timeline: settings.compact_timeline,
        sidebar_width: settings.sidebar_width,
        pinned_thread_ids: settings.pinned_thread_ids,
        pinned_project_ids: settings.pinned_project_ids,
        chat_gpt_plan_acknowledged_users: settings.chat_gpt_plan_acknowledged_users,
    }
}

fn bridge_speech_option(option: pl_studio_runtime::StudioSpeechOption) -> BridgeSpeechOptionDto {
    BridgeSpeechOptionDto {
        account_id: option.account_id,
        account_name: option.account_name,
    }
}

pub(crate) fn bridge_web_search_settings(
    settings: pl_studio_runtime::StudioWebSearchSettings,
) -> BridgeWebSearchSettingsDto {
    BridgeWebSearchSettingsDto {
        configured_mode: settings.configured_mode,
        effective_mode: settings.effective_mode,
        availability: settings.availability,
        context_size: settings.context_size,
        allowed_domains: settings.allowed_domains,
        country: settings.country,
        region: settings.region,
        city: settings.city,
        timezone: settings.timezone,
        account_id: settings.account_id,
        model_id: settings.model_id,
    }
}

pub(crate) fn bridge_deepseek_web_search_settings(
    settings: pl_studio_runtime::StudioDeepSeekWebSearchSettings,
) -> BridgeDeepSeekWebSearchSettingsDto {
    BridgeDeepSeekWebSearchSettingsDto {
        configured_enabled: settings.configured_enabled,
        effective_enabled: settings.effective_enabled,
        configured_fetch_enabled: settings.configured_fetch_enabled,
        effective_fetch_enabled: settings.effective_fetch_enabled,
        availability: settings.availability,
        account_id: settings.account_id,
    }
}

pub(crate) fn account_settings_request(
    operation_id: String,
    expected_revision: u64,
    input: AccountSettingsInput,
) -> Result<pl_studio_runtime::CreateAccountRequest, crate::api::studio::types::BridgeError> {
    let account = input.account;
    Ok(pl_studio_runtime::CreateAccountRequest {
        operation_id,
        expected_revision,
        account: pl_studio_runtime::AccountSettingsUpdate {
            account_id: account.account_id,
            authentication: account.authentication.into(),
            remote_compaction_policy: account.remote_compaction_policy.map(Into::into),
            response_idle_timeout_secs: account.response_idle_timeout_secs,
            template_id: account.template_id,
            protocol: account.protocol,
            name: account.name,
            base_url: account.base_url,
            secret: account.secret.into(),
            initial_billing_policy: account
                .initial_billing_policy
                .map(TryInto::try_into)
                .transpose()?,
            custom_models: account.custom_models.into_iter().map(Into::into).collect(),
            model_connection_modes: account
                .model_connection_modes
                .into_iter()
                .map(|mode| pl_studio_runtime::AccountModelConnectionUpdate {
                    model_id: mode.model_id,
                    connection_mode: mode.connection_mode,
                })
                .collect(),
            model_auto_compact_limits: account
                .model_auto_compact_limits
                .into_iter()
                .map(|limit| pl_studio_runtime::AccountModelAutoCompactUpdate {
                    model_id: limit.model_id,
                    limit: limit.limit,
                })
                .collect(),
        },
    })
}

#[cfg(test)]
mod speech_tests {
    use super::*;
    use crate::api::studio::types::SettingsFieldInput;
    use pl_studio_runtime::{SettingsFieldUpdate, StudioGeneralSettings, StudioSpeechOption};
    use serde_json::json;

    #[test]
    fn general_speech_mapping_preserves_independent_values_and_uses_display_names() {
        let general: StudioGeneralSettings = serde_json::from_value(json!({
            "followActiveTurn": false,
            "compactTimeline": false,
            "speechInputAccountId": "input",
            "readAloudAccountId": "stale-output",
            "readAloudVoice": "tide",
            "interactionSound": false,
            "keepScreenAwake": false,
            "speechInputOptions": [{"accountId": "input", "accountName": "Speech API"}],
            "readAloudOptions": [{"accountId": "another", "accountName": "Read Aloud API"}],
        }))
        .unwrap();
        assert_eq!(
            general.speech_input_options,
            [StudioSpeechOption {
                account_id: "input".into(),
                account_name: "Speech API".into()
            }]
        );
        let bridge = bridge_general_settings(general);
        assert_eq!(bridge.speech_input_account_id.as_deref(), Some("input"));
        assert_eq!(
            bridge.read_aloud_account_id.as_deref(),
            Some("stale-output")
        );
        assert_eq!(bridge.read_aloud_voice, "tide");
        assert!(
            !bridge.follow_active_turn && !bridge.interaction_sound && !bridge.keep_screen_awake
        );
        assert_eq!(bridge.speech_input_options[0].account_name, "Speech API");
        assert_eq!(bridge.read_aloud_options[0].account_id, "another");
        assert_eq!(bridge.read_aloud_options[0].account_name, "Read Aloud API");
    }

    #[test]
    fn speech_field_updates_keep_their_exact_type_and_intent() {
        use SettingsFieldInput as Input;
        use SettingsFieldUpdate as Update;
        for (input, expected) in [
            (
                Input::GeneralSpeechInputAccount {
                    value: Some("input".into()),
                },
                Update::GeneralSpeechInputAccount {
                    value: Some("input".into()),
                },
            ),
            (
                Input::GeneralReadAloudAccount { value: None },
                Update::GeneralReadAloudAccount { value: None },
            ),
            (
                Input::GeneralReadAloudVoice {
                    value: "tide".into(),
                },
                Update::GeneralReadAloudVoice {
                    value: "tide".into(),
                },
            ),
            (
                Input::GeneralInteractionSound { value: false },
                Update::GeneralInteractionSound { value: false },
            ),
            (
                Input::GeneralKeepScreenAwake { value: true },
                Update::GeneralKeepScreenAwake { value: true },
            ),
        ] {
            assert_eq!(Update::from(input), expected);
        }
    }
}
