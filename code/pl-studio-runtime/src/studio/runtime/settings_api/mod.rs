//! Studio Settings 命令与权威查询。

mod account_usage;
mod profiles;

use crate::mode::ThreadModeId;
use crate::{
    CommandEffectPoint, CreateAccountRequest, RemoveAccountModelRequest, RemoveAccountRequest,
    SetAccountBillingPolicyRequest, SetAccountModelEnabledRequest, SetDefaultAccountRequest,
    SettingsCommandReply, SettingsFieldUpdate, SettingsStateResponse,
    UpdatePermissionSettingsRequest, UpdateSettingsFieldRequest,
};
use anyhow::Result;
use pl_studio_config::speech::SpeechService;

use crate::account_usage::account_usage_query_kind;
use crate::approval::PermissionMode;
use crate::config::{AccountId, ModelRouteConfig, ReasoningEffort};

use super::StudioRuntime;

mod account_edit;
mod account_patch;
mod acp;
mod acp_detection;
mod acp_install;
mod speech;
mod view;

use account_edit::invalid_settings_argument;
pub(crate) use view::{
    account_model_catalog, account_settings, model_catalog_snapshot, model_catalog_state,
};
use view::{normalized_optional, normalized_string_list, settings_config_snapshot};

// Local UI history: allow many identities on one installation but bound config growth.
// On overflow, reject the new entry rather than forgetting an existing acknowledgment.
const MAX_CHAT_GPT_PLAN_ACKNOWLEDGED_USERS: usize = 64;

/// 调用方须持有配置提交边界，以便与同步更新的 ACP 连接代次对齐。
fn project_settings_config(
    acp: &super::acp_accounts::AcpAccountRuntime,
    state: &crate::ConfigRuntimeSnapshot,
    builtin_agents: &dyn crate::config::AgentDefinitionCatalog,
) -> Result<crate::SettingsConfigSnapshot> {
    let acp_accounts = acp.settings_view(state.revision, &state.acp)?;
    settings_config_snapshot(state, acp_accounts, builtin_agents)
}

pub(crate) fn read_settings_config_state(
    acp: &super::acp_accounts::AcpAccountRuntime,
    state: &crate::ConfigRuntimeSnapshot,
    builtin_agents: &dyn crate::config::AgentDefinitionCatalog,
) -> Result<crate::StudioSettingsConfigStateSnapshot> {
    let config = project_settings_config(acp, state, builtin_agents)?;
    Ok(crate::StudioSettingsConfigStateSnapshot {
        state: crate::ObservedResource::ready(config.revision, config.updated_at, config),
    })
}

impl super::AccountServices {
    pub(super) fn read_settings(&self) -> Result<SettingsStateResponse> {
        // 同一 Settings command 边界内取得配置与 ACP 投影：不会看到"提交已生效但身份未对齐"的中间态。
        // 外层是命令边界错误，内层是投影错误；两层都保留为命令错误，不丢弃任何一层。
        self.config_runtime
            .with_consistent_snapshot(|state, catalog| {
                Ok(SettingsStateResponse {
                    config: project_settings_config(
                        &self.acp_accounts,
                        state,
                        self.config_runtime.agents(),
                    )?,
                    catalog: model_catalog_snapshot(state, catalog)?,
                })
            })
            .map_err(anyhow::Error::from)
            .flatten()
    }
}

#[derive(Clone, Copy)]
pub struct StudioSettingsHandle<'a> {
    pub(super) runtime: &'a StudioRuntime,
}

impl StudioRuntime {
    pub fn settings(&self) -> StudioSettingsHandle<'_> {
        StudioSettingsHandle { runtime: self }
    }
}

impl StudioSettingsHandle<'_> {
    pub fn observe_config(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::LatestObservation<crate::StudioSettingsConfigStateSnapshot> {
        crate::config::observation::observe_settings_config(
            &self.runtime.config_runtime,
            self.runtime.accounts.acp_accounts.clone(),
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    pub fn observe_agent_profiles(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::LatestObservation<crate::StudioAgentProfilesStateSnapshot> {
        crate::config::observation::observe_agent_profiles(
            &self.runtime.config_runtime,
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    pub fn read(self) -> Result<SettingsStateResponse> {
        self.runtime.accounts.read_settings()
    }

    /// Applies one typed settings field/resource mutation.
    ///
    /// The closure starts from the runtime's canonical desired configuration,
    /// so a command never carries an old sibling field back into the store.
    /// Route model and effort updates deliberately have separate variants; the
    /// unchanged half is resolved from the current canonical route.
    pub async fn apply_field(
        self,
        request: UpdateSettingsFieldRequest,
    ) -> Result<SettingsCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        if let SettingsFieldUpdate::ProjectPinned { id, value: true } = &request.update {
            let projects = self
                .runtime
                .workspaces
                .directory_state
                .project_snapshot()
                .await;
            anyhow::ensure!(
                !projects.iter().any(|project| {
                    project.kind == crate::WorkspaceKind::Standalone && id.trim() == project.id
                }),
                "the standalone workspace cannot be pinned"
            );
        }
        let mark_skills_stale = matches!(
            &request.update,
            SettingsFieldUpdate::SkillsEnabled { .. }
                | SettingsFieldUpdate::SkillsAutoLearn { .. }
                | SettingsFieldUpdate::SkillsSystemEnabled { .. }
                | SettingsFieldUpdate::SkillsProjectDir { .. }
                | SettingsFieldUpdate::SkillsExternalDirs { .. }
                | SettingsFieldUpdate::SkillDisabled { .. }
                | SettingsFieldUpdate::SkillsAutoLearnMinToolCalls { .. }
        );
        let effect = match &request.update {
            SettingsFieldUpdate::GeneralFollowActiveTurn { .. }
            | SettingsFieldUpdate::GeneralSpeechInputAccount { .. }
            | SettingsFieldUpdate::GeneralReadAloudAccount { .. }
            | SettingsFieldUpdate::GeneralReadAloudVoice { .. }
            | SettingsFieldUpdate::GeneralInteractionSound { .. }
            | SettingsFieldUpdate::GeneralKeepScreenAwake { .. }
            | SettingsFieldUpdate::GeneralCompactTimeline { .. }
            | SettingsFieldUpdate::GeneralLanguage { .. }
            | SettingsFieldUpdate::GeneralSidebarWidth { .. }
            | SettingsFieldUpdate::ThreadPinned { .. }
            | SettingsFieldUpdate::ProjectPinned { .. }
            | SettingsFieldUpdate::ChatGptPlanAcknowledged { .. } => CommandEffectPoint::Immediate,
            _ => CommandEffectPoint::FutureSession,
        };
        let (state, changed) = self
            .runtime
            .accounts
            .commit_settings_field(request.update)?;
        if mark_skills_stale {
            self.runtime.catalog.skills.mark_all_stale().await;
        }
        self.runtime
            .accounts
            .settings_command_reply(request.operation_id, &state, changed, effect)
    }

    pub fn save_permission(
        self,
        request: UpdatePermissionSettingsRequest,
    ) -> Result<SettingsCommandReply> {
        self.runtime.accounts.save_permission_settings(request)
    }

    pub async fn reload(self, expected_revision: u64) -> Result<SettingsStateResponse> {
        self.runtime
            .config_runtime
            .reload_from_disk(expected_revision)?;
        self.runtime.reconcile_pending_mcp_scopes().await;
        if !self.runtime.files().desktop_mount_enabled()? {
            self.runtime.workspaces.remote_mounts.stop_all();
        }
        self.runtime.catalog.skills.mark_all_stale().await;
        self.read()
    }
}

use super::super::StudioAccountsHandle;

impl StudioAccountsHandle<'_> {
    /// Reads the canonical built-in account and model catalog.
    pub fn load_catalog(self) -> Result<crate::AccountCatalogSnapshot> {
        let mut snapshot = pl_model::config::builtin_account_catalog()?.snapshot()?;
        for template in &mut snapshot.templates {
            template.supports_usage_query =
                Some(account_usage_query_kind(Some(template.id.as_str())).is_some());
        }
        // Keep the PL base revision in the hash input: it also covers transport profiles
        // that are not represented by the catalog DTO itself.
        let value = serde_json::to_value(&snapshot)?;
        snapshot.revision = crate::hash::canonical_json_hash(&value);
        Ok(snapshot)
    }

    pub async fn create(self, request: CreateAccountRequest) -> Result<SettingsCommandReply> {
        let reply = self.runtime.accounts.create_account(request).await?;
        self.runtime.reconcile_pending_mcp_scopes().await;
        Ok(reply)
    }

    /// Applies only the target model's enablement intent against the latest account.
    pub fn set_model_enabled(
        self,
        request: SetAccountModelEnabledRequest,
    ) -> Result<SettingsCommandReply> {
        self.runtime.accounts.set_account_model_enabled(request)
    }

    /// `None` clears the override; explicit `Unknown` remains a distinct persisted intent.
    pub fn set_billing_policy(
        self,
        request: SetAccountBillingPolicyRequest,
    ) -> Result<SettingsCommandReply> {
        self.runtime.accounts.set_account_billing_policy(request)
    }

    pub fn set_default(self, request: SetDefaultAccountRequest) -> Result<SettingsCommandReply> {
        self.runtime.accounts.set_default_account(request)
    }

    pub fn remove_model(self, request: RemoveAccountModelRequest) -> Result<SettingsCommandReply> {
        self.runtime.accounts.remove_account_model(request)
    }

    pub async fn remove(self, request: RemoveAccountRequest) -> Result<SettingsCommandReply> {
        let reply = self.runtime.accounts.remove_account(request).await?;
        self.runtime.reconcile_pending_mcp_scopes().await;
        Ok(reply)
    }
}

impl crate::studio::runtime::AccountServices {
    async fn with_chatgpt_account_claim<T>(
        &self,
        intent: &crate::AccountAuthenticationIntent,
        account_id: &str,
        save: impl FnOnce(Option<super::chatgpt_auth::LoginClaim>) -> Result<T>,
    ) -> Result<T> {
        let state = self
            .chatgpt_auth
            .with_claim(intent, account_id, &self.config_runtime, save)?;
        if matches!(intent, crate::AccountAuthenticationIntent::ApiKey) {
            self.chatgpt_auth.discard_account(account_id).await?;
        }
        Ok(state)
    }

    fn save_permission_settings(
        &self,
        request: UpdatePermissionSettingsRequest,
    ) -> Result<SettingsCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&request.operation_id)?;
        let mode = PermissionMode::from_label(&request.mode)
            .ok_or_else(|| invalid_settings_argument("Unsupported permission mode"))?;
        let mut changed = false;
        let state = self
            .config_runtime
            .update_with_effective(None, |config, _| {
                let mut config = config.clone();
                changed = config.runtime.permission_mode != mode;
                config.runtime.permission_mode = mode;
                Ok(config)
            })?;
        self.settings_command_reply(
            request.operation_id,
            &state,
            changed,
            CommandEffectPoint::FutureSession,
        )
    }

    async fn create_account(&self, request: CreateAccountRequest) -> Result<SettingsCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&request.operation_id)?;
        let authentication = request.account.authentication.clone();
        let account_id = request.account.account_id.clone();
        let state = self
            .with_chatgpt_account_claim(&authentication, &account_id, |credential| {
                Ok(self.config_runtime.update_with_credential_intents(
                    request.expected_revision,
                    crate::config::credential_commit::CredentialIntents::for_account(
                        &account_id,
                        &authentication,
                    ),
                    |desired, effective| {
                        let id = AccountId::new(request.account.account_id.trim())?;
                        if desired.models.accounts.contains_key(&id) {
                            return Err(crate::PureError::ConfigError(
                                "account already exists; use a field patch".into(),
                            ));
                        }
                        account_edit::account_configuration(
                            request.account,
                            effective,
                            credential,
                            &self.config_runtime,
                        )
                        .map_err(|error| crate::PureError::ConfigError(error.to_string()))
                    },
                )?)
            })
            .await?;
        self.settings_command_reply(
            request.operation_id,
            &state,
            true,
            CommandEffectPoint::FutureSession,
        )
    }

    fn set_account_model_enabled(
        &self,
        request: SetAccountModelEnabledRequest,
    ) -> Result<SettingsCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&request.operation_id)?;
        let account_id = AccountId::new(request.account_id.clone())?;
        let mut changed = false;
        let state = self
            .config_runtime
            .update_with_effective(None, |desired, effective| {
                let mut next = desired.clone();
                // The effective account validates online membership. The config owner removes
                // its non-persistent overlay before saving, without promoting discovered models.
                let mut account = effective
                    .models
                    .accounts
                    .get(&account_id)
                    .cloned()
                    .ok_or_else(|| {
                        crate::PureError::ConfigError(format!("unknown account: {account_id}"))
                    })?;
                account.set_model_enabled(&request.model_id, request.enabled)?;
                changed = desired.models.accounts.get(&account_id).is_some_and(|old| {
                    old.model_enabled_overrides() != account.model_enabled_overrides()
                });
                next.models.accounts.insert(account_id.clone(), account);
                Ok(next)
            })?;
        self.settings_command_reply(
            request.operation_id,
            &state,
            changed,
            CommandEffectPoint::Immediate,
        )
    }

    fn set_account_billing_policy(
        &self,
        request: SetAccountBillingPolicyRequest,
    ) -> Result<SettingsCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&request.operation_id)?;
        let account_id = AccountId::new(request.account_id.clone())?;
        let mut changed = false;
        let state = self
            .config_runtime
            .update_with_effective(None, |desired, _| {
                let mut next = desired.clone();
                let account = next.models.accounts.get_mut(&account_id).ok_or_else(|| {
                    crate::PureError::ConfigError(format!("unknown account: {account_id}"))
                })?;
                let value = request.billing_policy.value();
                changed = account.billing_policy != value;
                account.billing_policy = value;
                Ok(next)
            })?;
        self.settings_command_reply(
            request.operation_id,
            &state,
            changed,
            CommandEffectPoint::FutureSession,
        )
    }

    fn set_default_account(
        &self,
        request: SetDefaultAccountRequest,
    ) -> Result<SettingsCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&request.operation_id)?;
        let current = self.config_runtime.read()?;
        let account_id = AccountId::new(request.account_id.trim())?;
        let account = current
            .config
            .models
            .accounts
            .get(&account_id)
            .ok_or_else(|| invalid_settings_argument("Default account does not exist"))?;
        let models = account
            .selectable_catalog(Some(pl_model::model::ModelType::Text))?
            .into_iter()
            .map(|entry| entry.model)
            .collect::<Vec<_>>();
        let current_route = current
            .config
            .mode_model_routes
            .get(&ThreadModeId::auto())
            .filter(|route| route.account_id == account_id);
        let model = current_route
            .and_then(|route| {
                models
                    .iter()
                    .find(|model| model.spec.metadata.model_id == route.model_id)
            })
            .or_else(|| {
                current
                    .config
                    .models
                    .routes
                    .values()
                    .find(|route| route.account_id == account_id)
                    .and_then(|route| {
                        models
                            .iter()
                            .find(|model| model.spec.metadata.model_id == route.model_id)
                    })
            })
            .or_else(|| models.first())
            .ok_or_else(|| invalid_settings_argument("Default account has no usable models"))?;
        let effort = current_route
            .and_then(|route| {
                (route.model_id == model.spec.metadata.model_id).then_some(route.effort.as_ref())
            })
            .flatten()
            .map(|effort| effort.as_str());
        let route = validated_route(
            &current.config,
            "Default account",
            account_id.as_str(),
            &model.spec.metadata.model_id,
            effort,
        )?;
        let mut next = current.config.clone();
        next.mode_model_routes.insert(ThreadModeId::auto(), route);
        let state = self
            .config_runtime
            .replace(request.expected_revision, next)?;
        self.settings_command_reply(
            request.operation_id,
            &state,
            current.canonical_config() != state.canonical_config(),
            CommandEffectPoint::FutureSession,
        )
    }

    fn remove_account_model(
        &self,
        request: RemoveAccountModelRequest,
    ) -> Result<SettingsCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&request.operation_id)?;
        let account_id = AccountId::new(request.account_id.trim())?;
        let model_id = request.model_id.trim();
        if model_id.is_empty() {
            return Err(invalid_settings_argument(
                "Model model_id must not be empty",
            ));
        }
        let mut changed = false;
        let agents = self.config_runtime.agent_catalog();
        let state = self.config_runtime.update_with_effective(
            request.expected_revision,
            |desired, _effective| {
                let mut next = desired.clone();
                let account = next.models.accounts.get_mut(&account_id).ok_or_else(|| {
                    crate::PureError::ConfigError(format!("account does not exist: {account_id}"))
                })?;
                account.remove_manual_model(model_id)?;
                next.validate_declarations(|| crate::config::system_profile_ids(agents.as_ref()))?;
                changed = desired != &next;
                Ok(next)
            },
        )?;
        self.settings_command_reply(
            request.operation_id,
            &state,
            changed,
            CommandEffectPoint::FutureSession,
        )
    }

    async fn remove_account(&self, request: RemoveAccountRequest) -> Result<SettingsCommandReply> {
        pl_studio_session::command_receipts::validate_operation_id(&request.operation_id)?;
        let current = self.config_runtime.read()?;
        let next = crate::config_editor::remove_account(
            &current.config,
            &request.account_id,
            request.replacement_account_id.as_deref(),
            self.config_runtime.agents(),
        )?;
        let state = self
            .with_chatgpt_account_claim(
                &crate::AccountAuthenticationIntent::ApiKey,
                &request.account_id,
                |_| {
                    Ok(self
                        .config_runtime
                        .replace(request.expected_revision, next)?)
                },
            )
            .await?;
        self.settings_command_reply(
            request.operation_id,
            &state,
            current.canonical_config() != state.canonical_config(),
            CommandEffectPoint::FutureSession,
        )
    }

    fn commit_settings_field(
        &self,
        update: SettingsFieldUpdate,
    ) -> Result<(crate::ConfigRuntimeSnapshot, bool)> {
        let mut changed = false;

        let builtin_agents = self.config_runtime.agent_catalog();
        let state = self
            .config_runtime
            .update_with_effective(None, |desired, effective| {
                let mut config = desired.clone();
                match update {
                    SettingsFieldUpdate::DelegationMode { value } => {
                        config.delegation.mode = value;
                    }
                    SettingsFieldUpdate::DelegationPreference { value } => {
                        config.delegation.preference = value;
                    }
                    SettingsFieldUpdate::InstructionBaseOverride { value } => {
                        config.instructions.base_override = value;
                    }
                    SettingsFieldUpdate::InstructionDeveloper { value } => {
                        config.instructions.developer = value;
                    }
                    SettingsFieldUpdate::InstructionUser { value } => {
                        config.instructions.user = value;
                    }
                    SettingsFieldUpdate::ProjectDocMaxBytes { value } => {
                        config.instructions.project_doc_max_bytes = usize::try_from(value)
                            .map_err(|_| {
                                crate::PureError::ConfigError(
                                    "projectDocMaxBytes exceeds this platform".to_string(),
                                )
                            })?;
                    }
                    SettingsFieldUpdate::ProjectDocFallbackFilenames { value } => {
                        config.instructions.project_doc_fallback_filenames =
                            normalized_string_list(value);
                    }
                    SettingsFieldUpdate::SkillsEnabled { value } => config.skills.enabled = value,
                    SettingsFieldUpdate::SkillsAutoLearn { value } => {
                        config.skills.auto_learn = value;
                    }
                    SettingsFieldUpdate::SkillsSystemEnabled { value } => {
                        config.skills.system.enabled = value;
                    }
                    SettingsFieldUpdate::SkillsProjectDir { value } => {
                        config.skills.project_dir = value
                    }
                    SettingsFieldUpdate::SkillsExternalDirs { value } => {
                        config.skills.external_dirs = normalized_string_list(value);
                    }
                    SettingsFieldUpdate::SkillDisabled { id, value } => {
                        set_list_membership(&mut config.skills.disabled, id, value);
                    }
                    SettingsFieldUpdate::SkillsAutoLearnMinToolCalls { value } => {
                        config.skills.auto_learn_min_tool_calls = value;
                    }
                    SettingsFieldUpdate::GeneralFollowActiveTurn { value } => {
                        config.ui.follow_active_turn = value;
                    }
                    SettingsFieldUpdate::GeneralSpeechInputAccount { value } => {
                        config.ui.speech_input_account_id = speech_account_edit(
                            value,
                            desired.ui.speech_input_account_id.as_ref(),
                            effective,
                            SpeechService::Input,
                        )?;
                    }
                    SettingsFieldUpdate::GeneralReadAloudAccount { value } => {
                        config.ui.read_aloud_account_id = speech_account_edit(
                            value,
                            desired.ui.read_aloud_account_id.as_ref(),
                            effective,
                            SpeechService::ReadAloud,
                        )?;
                    }
                    SettingsFieldUpdate::GeneralReadAloudVoice { value } => {
                        config.ui.read_aloud_voice =
                            crate::StudioReadAloudVoice::from_id(&value).ok_or_else(|| {
                                crate::PureError::ConfigError(
                                    "Read aloud voice must be stella or tide".into(),
                                )
                            })?;
                    }
                    SettingsFieldUpdate::GeneralInteractionSound { value } => {
                        config.ui.interaction_sound = value;
                    }
                    SettingsFieldUpdate::GeneralKeepScreenAwake { value } => {
                        config.ui.keep_screen_awake = value;
                    }
                    SettingsFieldUpdate::GeneralCompactTimeline { value } => {
                        config.ui.compact_timeline = value;
                    }
                    SettingsFieldUpdate::GeneralLanguage { value } => {
                        config.ui.language = value;
                    }
                    SettingsFieldUpdate::GeneralSidebarWidth { value } => {
                        if !value.is_none_or(|width| (300..=440).contains(&width)) {
                            return Err(crate::PureError::ConfigError(
                                "sidebar width must be between 300 and 440".to_string(),
                            ));
                        }
                        config.ui.sidebar_width = value;
                    }
                    SettingsFieldUpdate::ThreadPinned { id, value } => {
                        set_list_membership(&mut config.ui.pinned_thread_ids, id, value);
                        if config.ui.pinned_thread_ids.len() > 64 {
                            return Err(crate::PureError::ConfigError(
                                "at most 64 pinned sessions are supported".to_string(),
                            ));
                        }
                    }
                    SettingsFieldUpdate::ProjectPinned { id, value } => {
                        set_list_membership(&mut config.ui.pinned_project_ids, id, value);
                        if config.ui.pinned_project_ids.len() > 64 {
                            return Err(crate::PureError::ConfigError(
                                "at most 64 pinned projects are supported".to_string(),
                            ));
                        }
                    }
                    SettingsFieldUpdate::ChatGptPlanAcknowledged { user_key } => {
                        if user_key.len() != 64
                            || !user_key
                                .bytes()
                                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                        {
                            return Err(crate::PureError::ConfigError(
                                "ChatGPT plan acknowledgment user key must be a 64-character lowercase hexadecimal SHA-256 digest".into(),
                            ));
                        }
                        let users = &mut config.ui.chat_gpt_plan_acknowledged_users;
                        set_list_membership(users, user_key, true);
                        if users.len() > MAX_CHAT_GPT_PLAN_ACKNOWLEDGED_USERS {
                            return Err(crate::PureError::ConfigError(format!(
                                "at most {MAX_CHAT_GPT_PLAN_ACKNOWLEDGED_USERS} ChatGPT plan acknowledgments are supported"
                            )));
                        }
                    }
                    SettingsFieldUpdate::WebSearchMode { value } => {
                        config.web_search.mode = parse_web_search_mode(&value)?;
                    }
                    SettingsFieldUpdate::WebSearchContextSize { value } => {
                        config.web_search.context_size =
                            parse_web_search_context_size(value.as_deref())?;
                    }
                    SettingsFieldUpdate::WebSearchAllowedDomains { value } => {
                        config.web_search.allowed_domains = normalized_string_list(value);
                    }
                    SettingsFieldUpdate::WebSearchCountry { value } => {
                        update_web_search_location(&mut config, |location| {
                            location.country = normalized_optional(value);
                        });
                    }
                    SettingsFieldUpdate::WebSearchRegion { value } => {
                        update_web_search_location(&mut config, |location| {
                            location.region = normalized_optional(value);
                        });
                    }
                    SettingsFieldUpdate::WebSearchCity { value } => {
                        update_web_search_location(&mut config, |location| {
                            location.city = normalized_optional(value);
                        });
                    }
                    SettingsFieldUpdate::WebSearchTimezone { value } => {
                        update_web_search_location(&mut config, |location| {
                            location.timezone = normalized_optional(value);
                        });
                    }
                    SettingsFieldUpdate::DeepSeekWebSearchEnabled { value } => {
                        config.deepseek_web_search.enabled = value;
                    }
                    SettingsFieldUpdate::DeepSeekWebFetchEnabled { value } => {
                        config.deepseek_web_search.fetch_enabled = value;
                    }
                    SettingsFieldUpdate::ModeModel {
                        mode_id,
                        account_id,
                        model_id,
                    } => RouteEdit::Model {
                        account_id,
                        model_id,
                    }
                    .apply_mode(&mut config, effective, &mode_id)?,
                    SettingsFieldUpdate::ModeReasoningEffort { mode_id, effort } => {
                        RouteEdit::Effort(effort).apply_mode(&mut config, effective, &mode_id)?
                    }
                    SettingsFieldUpdate::RoleModel {
                        role,
                        account_id,
                        model_id,
                    } => RouteEdit::Model {
                        account_id,
                        model_id,
                    }
                    .apply_role(
                        &mut config,
                        effective,
                        &role,
                        builtin_agents.as_ref(),
                    )?,
                    SettingsFieldUpdate::RoleReasoningEffort { role, effort } => RouteEdit::Effort(
                        effort,
                    )
                    .apply_role(&mut config, effective, &role, builtin_agents.as_ref())?,
                }
                config.validate_declarations(|| {
                    crate::config::system_profile_ids(builtin_agents.as_ref())
                })?;
                changed = desired != &config;
                Ok(config)
            })?;
        Ok((state, changed))
    }
}

fn set_list_membership(list: &mut Vec<String>, id: String, present: bool) {
    let id = id.trim();
    if present && !id.is_empty() && !list.iter().any(|item| item == id) {
        list.push(id.to_owned());
        list.sort();
    } else if !present {
        list.retain(|item| item != id);
    }
}

fn speech_account_edit(
    value: Option<String>,
    previous: Option<&AccountId>,
    config: &crate::StudioConfig,
    service: SpeechService,
) -> crate::Result<Option<AccountId>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let id = AccountId::new(value)
        .map_err(|_| crate::PureError::ConfigError("Invalid speech account ID".into()))?;
    // The config owner validates changes. An explicit repeat also rechecks availability
    // even though it would not change the persisted ID.
    if Some(&id) == previous {
        service.validate_account(config, &id)?;
    }
    Ok(Some(id))
}

fn parse_web_search_mode(value: &str) -> crate::Result<crate::WebSearchMode> {
    match value.trim() {
        "disabled" => Ok(crate::WebSearchMode::Disabled),
        "cached" => Ok(crate::WebSearchMode::Cached),
        "indexed" => Ok(crate::WebSearchMode::Indexed),
        "live" => Ok(crate::WebSearchMode::Live),
        _ => Err(crate::PureError::ConfigError(
            "Unsupported web search mode".to_string(),
        )),
    }
}

fn parse_web_search_context_size(
    value: Option<&str>,
) -> crate::Result<Option<crate::WebSearchContextSize>> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some("low") => Ok(Some(crate::WebSearchContextSize::Low)),
        Some("medium") => Ok(Some(crate::WebSearchContextSize::Medium)),
        Some("high") => Ok(Some(crate::WebSearchContextSize::High)),
        Some(_) => Err(crate::PureError::ConfigError(
            "Unsupported web search context size".to_string(),
        )),
    }
}

fn update_web_search_location(
    config: &mut crate::StudioConfig,
    update: impl FnOnce(&mut crate::WebSearchLocation),
) {
    let location = config
        .web_search
        .location
        .get_or_insert_with(Default::default);
    update(location);
    if location.is_empty() {
        config.web_search.location = None;
    }
}

enum RouteEdit {
    Model {
        account_id: String,
        model_id: String,
    },
    Effort(Option<String>),
}

impl RouteEdit {
    fn apply_mode(
        self,
        config: &mut crate::StudioConfig,
        effective: &crate::StudioConfig,
        id: &str,
    ) -> crate::Result<()> {
        let mode = ThreadModeId::new(id.trim().to_string())
            .map_err(|error| crate::PureError::ConfigError(error.to_string()))?;
        let route = self.resolve(
            effective,
            &format!("Thread Mode {mode}"),
            config.mode_model_routes.get(&mode),
        )?;
        config.mode_model_routes.insert(mode, route);
        Ok(())
    }

    fn apply_role(
        self,
        config: &mut crate::StudioConfig,
        effective: &crate::StudioConfig,
        role: &str,
        builtin_agents: &dyn crate::config::AgentDefinitionCatalog,
    ) -> crate::Result<()> {
        let key = role.trim();
        if key == crate::config::ROOT_AGENT_ROUTE_KEY {
            return Err(crate::PureError::ConfigError(
                "planner is a root identity, not a configurable child model role".to_string(),
            ));
        }
        let id = crate::AgentRoleId::new(key.to_string())?;
        let current = crate::config::effective_system_profile_route(config, key, builtin_agents)?;
        let route = self.resolve(effective, &format!("role {key}"), Some(&current))?;
        config.models.routes.insert(id, route);
        Ok(())
    }

    // Keep the desired route's effort only for the same account and model.
    // Validate against the effective catalog from this configuration transaction.
    fn resolve(
        self,
        effective: &crate::StudioConfig,
        subject: &str,
        current: Option<&ModelRouteConfig>,
    ) -> crate::Result<ModelRouteConfig> {
        let (account, model, effort) = match &self {
            Self::Model {
                account_id,
                model_id,
            } => {
                let effort = current
                    .filter(|route| {
                        route.account_id.as_str() == account_id.trim()
                            && route.model_id == model_id.trim()
                    })
                    .and_then(|route| route.effort.as_ref())
                    .map(|value| value.as_str());
                (account_id.as_str(), model_id.as_str(), effort)
            }
            Self::Effort(effort) => {
                let route = current.ok_or_else(|| {
                    crate::PureError::ConfigError(format!("{subject} has no model route"))
                })?;
                (
                    route.account_id.as_str(),
                    route.model_id.as_str(),
                    effort.as_deref(),
                )
            }
        };
        validated_route(effective, subject, account, model, effort)
            .map_err(|error| crate::PureError::ConfigError(error.to_string()))
    }
}

pub(super) fn validated_route(
    config: &crate::StudioConfig,
    subject: &str,
    account_id: &str,
    model_id: &str,
    effort: Option<&str>,
) -> Result<ModelRouteConfig> {
    validate_route(config, subject, account_id, model_id, effort, false)
}

/// A model change can carry a selection from the previous model. Keep a valid
/// explicit effort, otherwise omit it so the target's own default/first candidate
/// is chosen at binding. Direct edits of the current model stay strict.
pub(super) fn validated_thread_route(
    config: &crate::StudioConfig,
    subject: &str,
    previous: &ModelRouteConfig,
    request: &crate::SetThreadModelRouteRequest,
) -> Result<ModelRouteConfig> {
    let switching = previous.account_id.as_str() != request.account_id.trim()
        || previous.model_id != request.model_id.trim();
    validate_route(
        config,
        subject,
        &request.account_id,
        &request.model_id,
        request.effort.as_deref(),
        switching,
    )
}

fn validate_route(
    config: &crate::StudioConfig,
    subject: &str,
    account_id: &str,
    model_id: &str,
    effort: Option<&str>,
    switching: bool,
) -> Result<ModelRouteConfig> {
    let account_id = account_id.trim();
    let model_id = model_id.trim();
    let account_key = AccountId::new(account_id)?;
    let account = config.models.accounts.get(&account_key).ok_or_else(|| {
        crate::StudioError::invalid_argument(format!(
            "{subject} references missing account: {account_id}"
        ))
    })?;
    let models = account.effective_models(None)?;
    let model = models
        .iter()
        .find(|model| model.spec.metadata.model_id == model_id)
        .ok_or_else(|| {
            crate::StudioError::invalid_argument(format!(
                "{subject} references missing model: {account_id}.{model_id}"
            ))
        })?;
    let resolved_effort = match effort.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value)
            if model
                .supported_efforts()
                .iter()
                .any(|candidate| candidate == value) =>
        {
            Some(value.to_owned())
        }
        Some(value) if !switching => {
            return Err(crate::StudioError::invalid_argument(format!(
                "{subject} uses unsupported effort '{value}' for model {account_id}.{model_id}"
            ))
            .into());
        }
        _ => None,
    };
    Ok(ModelRouteConfig {
        account_id: account_key,
        model_id: model_id.to_string(),
        effort: resolved_effort.map(ReasoningEffort::new),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SetThreadModelRouteRequest;
    use crate::StudioUiLanguage;
    use crate::config::{ConfigPaths, ConfigStore, StudioConfig};
    use crate::{StudioHostKind, StudioRuntimeOptions};
    use anyhow::Context;

    #[test]
    fn route_switch_uses_only_target_effort_candidates() -> Result<()> {
        use pl_model::{config::AccountConfig, model::CatalogModel};
        let mut config = StudioConfig::default_config()?;
        let target = AccountId::new("effort-target")?;
        let previous = ModelRouteConfig {
            account_id: AccountId::new("previous")?,
            model_id: "reasoning".into(),
            effort: Some(ReasoningEffort::new("max")),
        };
        let mut model = CatalogModel::compatible("reasoning");
        model.spec.capabilities.reasoning = true;
        model.spec.parameters = vec![pl_model::model::effort_parameter(
            "reasoning_effort",
            &["low", "high"],
            Some("high"),
        )];
        let mut first = model.clone();
        first.spec.metadata.model_id = "first".into();
        first.spec.parameters[0].default = None;
        config.models.accounts.insert(
            target.clone(),
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "effort-target",
                    "http://localhost/v1",
                ),
                vec![model, first, CatalogModel::compatible("plain")],
            ),
        );
        for (id, effort, expected) in [
            ("reasoning", "low", Some("low")),
            ("reasoning", "max", Some("high")),
            ("first", "max", Some("low")),
            ("plain", "max", None),
        ] {
            let request = crate::SetThreadModelRouteRequest {
                operation_id: "select".into(),
                expected_model_route_revision: 1,
                account_id: target.to_string(),
                model_id: id.into(),
                effort: Some(effort.into()),
                service_tier: None,
            };
            let model = validated_thread_route(&config, "root", &previous, &request)?;
            let route = config
                .models
                .resolve_route(crate::config::root_agent_route_id(), &model)?;
            assert_eq!(route.effort.as_ref().map(ReasoningEffort::as_str), expected);
            if effort == "max" {
                assert!(model.effort.is_none());
                assert!(validated_thread_route(&config, "root", &model, &request).is_err());
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn withdrawn_thread_speed_can_be_cleared_without_writing_mode_defaults() -> Result<()> {
        use crate::studio::model_route::{self, MODEL_ROUTE_EXTENSION};
        use any_agent::thread::extensions::ExtensionMutation;

        // A model without speed candidates represents the catalog after withdrawal.
        // No requests are expected to either fixture supplier.
        let env = crate::runtime_test_support::Environment::new(vec![], vec![]).await?;
        let result = async {
            let runtime = &env.runtime;
            let id = runtime
                .create_thread(&env.project.id, "Speed recovery")
                .await?
                .id;
            let thread = runtime.ensure_thread_owner(&id).await?;
            let state = thread.snapshot();
            let previous = &state.extensions[MODEL_ROUTE_EXTENSION];
            let mut selector = model_route::decode(&previous.payload)?;
            let update = runtime
                .settings()
                .apply_field(UpdateSettingsFieldRequest {
                    operation_id: "change-mode-default".into(),
                    update: SettingsFieldUpdate::ModeModel {
                        mode_id: crate::mode::ThreadModeId::auto().to_string(),
                        account_id: "child-fixture".into(),
                        model_id: selector.model.model_id.clone(),
                    },
                })
                .await?;
            let settings = update.snapshot.config;
            let request =
                |operation: &str, revision, tier: Option<&str>| SetThreadModelRouteRequest {
                    operation_id: operation.into(),
                    expected_model_route_revision: revision,
                    account_id: "root-fixture".into(),
                    model_id: crate::runtime_test_support::MODEL.into(),
                    effort: None,
                    service_tier: tier.map(str::to_owned),
                };
            let error = runtime
                .save_thread_model_route(
                    &id,
                    request("reject", previous.revision, Some("ultrafast")),
                )
                .await
                .expect_err("unsupported tier is rejected before writing the route");
            assert!(error.to_string().contains("service_tier"));
            assert_eq!(
                thread.snapshot().extensions[MODEL_ROUTE_EXTENSION],
                *previous
            );

            // Simulate a selection legitimately saved before the catalog removed it.
            selector.service_tier = Some("ultrafast".into());
            let committed = thread
                .mutate_extensions(vec![ExtensionMutation::Put {
                    id: MODEL_ROUTE_EXTENSION.into(),
                    expected_revision: Some(previous.revision),
                    payload: model_route::encode(&selector)?,
                }])
                .await?;
            let revision = committed[MODEL_ROUTE_EXTENSION].revision;
            thread.flush().await?;
            runtime.thread_observations.synchronize(Some(&id)).await?;
            let unavailable = runtime
                .thread_snapshot(&id)
                .await?
                .model_route
                .context("withdrawn route")?;
            assert_eq!(unavailable.service_tier.as_deref(), Some("ultrafast"));
            assert!(!unavailable.available);

            let reply = runtime
                .save_thread_model_route(&id, request("standard", revision, None))
                .await?;
            assert_eq!(reply.receipt.effect, CommandEffectPoint::NextModelRequest);
            assert!(!reply.mode_default_saved);
            assert!(reply.warning.is_none());
            assert_eq!(reply.settings.config, settings);
            assert_eq!(runtime.settings().read()?.config, settings);
            let saved = model_route::saved(&thread.snapshot())?.context("restored route")?;
            assert_eq!(saved.route.model, selector.model);
            assert_eq!(saved.route.service_tier, None);
            assert!(saved.revision > revision);
            Ok(())
        }
        .await;
        env.finish(result).await
    }

    #[tokio::test]
    async fn ui_language_commands_publish_persist_and_survive_restart() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = ConfigStore::new(
            ConfigPaths::from_config_dir(home.path()),
            crate::config::test_config_environment(),
        );
        let mut config = StudioConfig::default_config()?;
        config.ui.compact_timeline = true;
        config.ui.sidebar_width = Some(400);
        config.instructions.user = "Keep the user's language preference out of prompts".into();
        store.save(&config)?;
        let options = || StudioRuntimeOptions {
            studio_home: Some(home.path().to_owned()),
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::desktop()
        };
        let runtime = StudioRuntime::initialize(options()).await?;
        let mut before = runtime.settings().read()?.config;
        assert_eq!(before.settings.general.language, StudioUiLanguage::System);
        for (index, language) in [
            StudioUiLanguage::Zh,
            StudioUiLanguage::En,
            StudioUiLanguage::System,
            StudioUiLanguage::Zh,
        ]
        .into_iter()
        .enumerate()
        {
            let reply = runtime
                .settings()
                .apply_field(UpdateSettingsFieldRequest {
                    operation_id: format!("language-{index}"),
                    update: SettingsFieldUpdate::GeneralLanguage { value: language },
                })
                .await?;
            assert_eq!(reply.receipt.effect, CommandEffectPoint::Immediate);
            assert!(reply.receipt.durable);
            assert!(reply.snapshot.config.revision > before.revision);
            let mut expected = before.settings;
            expected.general.language = language;
            assert_eq!(reply.snapshot.config.settings, expected);
            config.ui.language = language;
            assert_eq!(store.load()?, config);
            before = reply.snapshot.config;
        }
        let reply = runtime
            .settings()
            .apply_field(UpdateSettingsFieldRequest {
                operation_id: "resize-sidebar".into(),
                update: SettingsFieldUpdate::GeneralSidebarWidth { value: Some(380) },
            })
            .await?;
        assert_eq!(
            reply.snapshot.config.settings.general.language,
            before.settings.general.language
        );
        assert_eq!(store.load()?.ui.sidebar_width, Some(380));
        for (id, value) in [("one", true), ("two", true), ("one", false)] {
            runtime
                .settings()
                .apply_field(UpdateSettingsFieldRequest {
                    operation_id: format!("pin-{id}-{value}"),
                    update: SettingsFieldUpdate::ThreadPinned {
                        id: id.into(),
                        value,
                    },
                })
                .await?;
        }
        assert_eq!(store.load()?.ui.pinned_thread_ids, ["two"]);
        before = runtime.settings().read()?.config;
        runtime.shutdown_runtime().await?;
        let runtime = StudioRuntime::initialize(options()).await?;
        assert_eq!(runtime.settings().read()?.config.settings, before.settings);
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn chat_gpt_plan_acknowledgment_is_bounded_idempotent_and_projected() -> Result<()> {
        use crate::{CommandDisposition, ConfigRuntimeError, PureError};

        let home = tempfile::tempdir()?;
        let store = ConfigStore::new(
            ConfigPaths::from_config_dir(home.path()),
            crate::config::test_config_environment(),
        );
        let mut config = StudioConfig::default_config()?;
        // Start one entry below the limit rather than requiring 64 separate commits.
        let mut expected = (0..63)
            .map(|index| format!("{index:064x}"))
            .collect::<Vec<_>>();
        config.ui.chat_gpt_plan_acknowledged_users = expected.clone();
        store.save(&config)?;
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(home.path().to_owned()),
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        let result = async {
            let submit = |operation_id: &str, user_key: String| {
                runtime.settings().apply_field(UpdateSettingsFieldRequest {
                    operation_id: operation_id.into(),
                    update: SettingsFieldUpdate::ChatGptPlanAcknowledged { user_key },
                })
            };
            let before = runtime.settings().read()?.config;
            for (index, invalid_key) in [
                "a".repeat(63),
                "a".repeat(65),
                "A".repeat(64),
                "g".repeat(64),
                format!("{} ", "a".repeat(63)),
            ]
            .into_iter()
            .enumerate()
            {
                let error = submit(&format!("ack-invalid-{index}"), invalid_key)
                    .await
                    .unwrap_err();
                assert!(
                    matches!(
                        error.downcast_ref::<ConfigRuntimeError>(),
                        Some(ConfigRuntimeError::Core(PureError::ConfigError(message)))
                            if message.contains("lowercase hexadecimal SHA-256")
                    ),
                    "{error}"
                );
            }
            assert_eq!(runtime.settings().read()?.config, before);
            assert_eq!(store.load()?.ui.chat_gpt_plan_acknowledged_users, expected);

            let key = "a1".repeat(32);
            expected.push(key.clone());
            let reply = submit("ack-new", key.clone()).await?;
            assert_eq!(reply.receipt.disposition, CommandDisposition::Applied);
            assert_eq!(reply.receipt.effect, CommandEffectPoint::Immediate);
            assert!(reply.receipt.durable);
            assert_eq!(
                reply
                    .snapshot
                    .config
                    .settings
                    .general
                    .chat_gpt_plan_acknowledged_users,
                expected
            );
            let duplicate = submit("ack-duplicate", key).await?;
            assert_eq!(duplicate.receipt.disposition, CommandDisposition::NoChange);
            let error = submit("ack-overflow", "b2".repeat(32)).await.unwrap_err();
            assert!(
                matches!(
                    error.downcast_ref::<ConfigRuntimeError>(),
                    Some(ConfigRuntimeError::Core(PureError::ConfigError(message)))
                        if message.contains("at most 64")
                ),
                "{error}"
            );
            assert_eq!(
                runtime
                    .settings()
                    .read()?
                    .config
                    .settings
                    .general
                    .chat_gpt_plan_acknowledged_users,
                expected
            );
            assert_eq!(store.load()?.ui.chat_gpt_plan_acknowledged_users, expected);
            Ok(())
        }
        .await;
        runtime.shutdown_runtime().await?;
        result
    }
}
