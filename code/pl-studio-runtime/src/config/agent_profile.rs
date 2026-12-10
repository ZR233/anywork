use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{
    AgentBinding, AgentDefinitionSnapshot, AgentProfile, AgentProfileSnapshot, AgentWorkspaceMode,
};
use serde::{Deserialize, Serialize};

use crate::{PureError, Result};

use super::current_document::ProfileDocumentExt as _;
use super::fs_util::{DocumentReadError, read_regular_file};
use super::{
    AccountId, AgentRoleId, ConfigPaths, ConfigRuntimeError, ModelRouteConfig, ReasoningEffort,
    StudioConfig,
};

/// 单个用户 Agent TOML 的 canonical 格式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAgentProfile {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub display_name: String,
    pub description: String,
    pub when_to_use: String,
    pub binding: AgentBinding,
    #[serde(default)]
    pub workspace_mode: AgentWorkspaceMode,
}

/// 单文件诊断只排除对应 Profile，不阻断其余系统或用户 Profile。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfileDiagnostic {
    pub path: PathBuf,
    pub message: String,
}

/// 一次已发布扫描的 Profile 配置与诊断；派发视图还需排除禁用和不可执行项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentProfileCatalog {
    pub profiles: Vec<AgentProfile>,
    pub diagnostics: Vec<AgentProfileDiagnostic>,
    unavailable_profiles: BTreeSet<String>,
    /// Indices of Native preset-route diagnostics, inapplicable to automatic dispatch.
    native_route_diagnostics: BTreeSet<usize>,
    directory_error: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) enum NativeProfileCheck {
    OnScan,
    OnDispatch,
}

impl AgentProfileCatalog {
    /// Startup and explicit settings reload prepare checked profiles from one scan.
    pub(crate) fn load_validated(
        paths: &ConfigPaths,
    ) -> std::result::Result<Vec<AgentProfile>, super::ConfigRuntimeError> {
        let mut profiles = Vec::new();
        if !paths.reads_user_configuration() {
            return Ok(profiles);
        }
        let entries = match fs::read_dir(paths.agents_dir()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(profiles),
            Err(error) => return Err(PureError::from(error).into()),
        };
        for entry in entries {
            let path = entry.map_err(PureError::from)?.path();
            if path.extension().and_then(|value| value.to_str()) == Some("toml") {
                let document = read_user_profile(&path)?.ok_or_else(|| {
                    PureError::from(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("Agent Profile disappeared: {}", path.display()),
                    ))
                })?;
                profiles.push(materialize_user_profile(&path, document)?);
            }
        }
        profiles.sort_by(|a, b| a.definition.source.cmp(&b.definition.source));
        Ok(profiles)
    }

    pub(super) fn from_validated(
        profiles: Vec<AgentProfile>,
        config: &StudioConfig,
        acp: &super::AcpDefinitionsSnapshot,
        native_check: NativeProfileCheck,
        builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
    ) -> Self {
        let mut catalog = system_profiles(config, true, native_check, builtin_agents);
        for profile in profiles {
            catalog.push_profile(profile, config, acp, native_check);
        }
        catalog
    }

    /// 只保留启用 Profile 的执行视图；诊断保持原样。
    pub fn enabled_only(mut self) -> Self {
        self.profiles.retain(|profile| profile.enabled);
        self
    }

    /// Enabled role declarations for host admission; model qualification is checked separately.
    pub(crate) fn enabled_for_dispatch(&self) -> Result<Self> {
        if let Some(error) = &self.directory_error {
            return Err(PureError::ConfigError(error.clone()));
        }
        Ok(self.clone().enabled_only())
    }

    /// Derives the model-visible view from this scan, never a newer configuration read.
    /// Automatic mode needs enabled roles, not the availability of their fixed model routes.
    /// Deferred Native routes still require execution qualification at dispatch.
    pub(crate) fn executable(&self, mode: crate::DelegationMode) -> Result<Self> {
        let mut catalog = self.enabled_for_dispatch()?;
        catalog.profiles.retain(|profile| {
            if matches!(profile.binding, AgentBinding::Acp(_))
                && profile.workspace_mode == AgentWorkspaceMode::Review
            {
                return false;
            }
            // Automatic may replace a Native model route, never an ACP account definition.
            (mode == crate::DelegationMode::Automatic
                && matches!(profile.binding, AgentBinding::Native(_)))
                || !self
                    .unavailable_profiles
                    .contains(&profile.definition.definition_id)
        });
        if mode == crate::DelegationMode::Automatic {
            catalog.diagnostics = self
                .diagnostics
                .iter()
                .enumerate()
                .filter(|(index, _)| !self.native_route_diagnostics.contains(index))
                .map(|(_, diagnostic)| diagnostic.clone())
                .collect();
            catalog.native_route_diagnostics.clear();
        }
        Ok(catalog)
    }

    fn push_profile(
        &mut self,
        profile: AgentProfile,
        config: &StudioConfig,
        acp_definitions: &super::AcpDefinitionsSnapshot,
        native_check: NativeProfileCheck,
    ) {
        let availability = match &profile.binding {
            AgentBinding::Acp(acp) => acp_definitions
                .definitions
                .get(&acp.account_id)
                .ok_or_else(|| {
                    PureError::ConfigError(format!("unknown ACP account `{}`", acp.account_id))
                })
                .and_then(|entry| {
                    if entry.definition.enabled {
                        Ok(())
                    } else {
                        Err(PureError::ConfigError("ACP definition is disabled".into()))
                    }
                }),
            AgentBinding::Native(_) => match native_check {
                NativeProfileCheck::OnScan => {
                    crate::studio::delegation::resolve_current_child_route(config, &profile)
                        .map(|_| ())
                }
                NativeProfileCheck::OnDispatch => {
                    validate_native_profile_declaration(config, &profile)
                }
            },
        };
        if let Err(error) = availability {
            self.unavailable_profiles
                .insert(profile.definition.definition_id.clone());
            if matches!(profile.binding, AgentBinding::Native(_)) {
                self.native_route_diagnostics.insert(self.diagnostics.len());
            }
            self.diagnostics.push(AgentProfileDiagnostic {
                path: PathBuf::from(&profile.definition.source),
                message: format!(
                    "Agent Profile `{}` is unavailable: {error}",
                    profile.definition.definition_id
                ),
            });
        }
        self.profiles.push(profile);
    }

    #[cfg(test)]
    fn discover(
        paths: &ConfigPaths,
        config: &StudioConfig,
        acp: &super::AcpDefinitionsSnapshot,
        builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
    ) -> Self {
        Self::discover_with_disabled(
            paths,
            config,
            acp,
            false,
            NativeProfileCheck::OnScan,
            None,
            builtin_agents,
        )
    }

    /// 设置页保留被禁用的系统与用户 Profile；执行目录仍只返回启用项。
    pub fn discover_for_settings(
        paths: &ConfigPaths,
        config: &StudioConfig,
        acp: &super::AcpDefinitionsSnapshot,
        builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
    ) -> Self {
        Self::discover_for_settings_with_check(
            paths,
            config,
            acp,
            NativeProfileCheck::OnScan,
            None,
            builtin_agents,
        )
    }

    pub(super) fn discover_for_settings_with_check(
        paths: &ConfigPaths,
        config: &StudioConfig,
        acp: &super::AcpDefinitionsSnapshot,
        native_check: NativeProfileCheck,
        committed: Option<AgentProfile>,
        builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
    ) -> Self {
        Self::discover_with_disabled(
            paths,
            config,
            acp,
            true,
            native_check,
            committed,
            builtin_agents,
        )
    }

    fn discover_with_disabled(
        paths: &ConfigPaths,
        config: &StudioConfig,
        acp: &super::AcpDefinitionsSnapshot,
        include_disabled: bool,
        native_check: NativeProfileCheck,
        committed: Option<AgentProfile>,
        builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
    ) -> Self {
        let mut catalog = system_profiles(config, include_disabled, native_check, builtin_agents);
        if !paths.reads_user_configuration() {
            return catalog;
        }
        let agents_dir = paths.agents_dir();
        let entries = match fs::read_dir(&agents_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return catalog,
            Err(error) => {
                let message = format!("failed to read Agent Profile directory: {error}");
                catalog.directory_error = Some(message.clone());
                catalog.diagnostics.push(AgentProfileDiagnostic {
                    path: agents_dir,
                    message,
                });
                return catalog;
            }
        };
        let mut paths = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => {
                    let path = entry.path();
                    if path.extension().and_then(|value| value.to_str()) == Some("toml") {
                        paths.push(path);
                    }
                }
                Err(error) => {
                    let message = format!("failed to enumerate Agent Profile directory: {error}");
                    catalog.directory_error = Some(message.clone());
                    catalog.diagnostics.push(AgentProfileDiagnostic {
                        path: agents_dir.clone(),
                        message,
                    });
                }
            }
        }
        paths.sort();
        let mut committed = committed;
        for path in paths {
            let loaded = if committed
                .as_ref()
                .is_some_and(|profile| path == Path::new(&profile.definition.source))
            {
                Ok(committed.take())
            } else {
                read_user_profile(&path).and_then(|document| {
                    document
                        .filter(|document| include_disabled || document.profile.enabled)
                        .map(|document| materialize_user_profile(&path, document))
                        .transpose()
                        .map_err(Into::into)
                })
            };
            match loaded {
                Ok(Some(profile)) => catalog.push_profile(profile, config, acp, native_check),
                Ok(None) => {}
                Err(error) => catalog.diagnostics.push(AgentProfileDiagnostic {
                    path,
                    message: error.to_string(),
                }),
            }
        }
        catalog
    }
}

/// Resolves a current Native Profile against one configuration snapshot.
///
/// # Errors
/// Returns missing account/model bindings or invalid route parameters.
pub fn resolve_profile_route(
    config: &crate::config::StudioConfig,
    profile: &AgentProfile,
) -> Result<pl_model::config::ResolvedModelRoute> {
    let role = AgentRoleId::new(profile.definition.definition_id.clone())?;
    config
        .models
        .resolve_route(role, &native_profile_selector(profile)?)
}

pub(super) fn validate_native_profile_declaration(
    config: &StudioConfig,
    profile: &AgentProfile,
) -> Result<()> {
    config
        .models
        .route_availability(&native_profile_selector(profile)?)?;
    Ok(())
}

pub(super) fn native_profile_selector(profile: &AgentProfile) -> Result<ModelRouteConfig> {
    let AgentBinding::Native(native) = &profile.binding else {
        return Err(PureError::ConfigError(
            "ACP Profile has no Native model route".into(),
        ));
    };
    let route = native
        .route
        .as_ref()
        .ok_or_else(|| PureError::ConfigError("child Native Profile has no model route".into()))?;
    Ok(ModelRouteConfig {
        account_id: AccountId::new(route.account_id.clone())?,
        model_id: route.model_id.clone(),
        effort: route.effort.clone().map(ReasoningEffort::new),
    })
}

/// 原子创建或保存单个用户 Agent 文件；系统 Profile ID 永远不可写。
pub fn save_user_agent_profile(
    paths: &ConfigPaths,
    profile_id: &str,
    profile: &UserAgentProfile,
    config: &StudioConfig,
    acp: &super::AcpDefinitionsSnapshot,
) -> Result<bool> {
    Ok(save_profile(
        paths,
        profile_id,
        profile,
        config,
        acp,
        ProfileSave::OfflineRepair,
    )
    .map_err(PureError::from)?
    .is_some())
}

pub(super) enum ProfileSave<'a> {
    Checked(Option<&'a str>),
    /// Offline setup can replace malformed TOML without a prior published revision.
    OfflineRepair,
}

pub(super) fn save_profile(
    paths: &ConfigPaths,
    profile_id: &str,
    profile: &UserAgentProfile,
    config: &StudioConfig,
    acp: &super::AcpDefinitionsSnapshot,
    save: ProfileSave<'_>,
) -> ResultWithConfig<Option<AgentProfile>> {
    paths.ensure_user_configuration()?;
    validate_user_agent_profile_id(profile_id)?;
    let path = paths.agents_dir().join(format!("{profile_id}.toml"));
    let existing = match read_user_profile(&path) {
        Err(ConfigRuntimeError::Migration(_)) if matches!(save, ProfileSave::OfflineRepair) => None,
        result => result?,
    };
    if let ProfileSave::Checked(expected) = save
        && existing.as_ref().map(|document| document.revision.as_str()) != expected
    {
        return Err(ConfigRuntimeError::ProfileConflict(profile_id.into()));
    }
    if existing
        .as_ref()
        .is_some_and(|document| document.profile == *profile)
    {
        return Ok(None);
    }
    validate_user_profile(profile_id, profile, config, acp)?;
    let content = super::current_document::profile_from_current(profile)
        .and_then(|document| document.encode())
        .map_err(|error| {
            PureError::ConfigError(format!("failed to serialize Agent Profile: {error}"))
        })?;
    let document = CurrentUserProfile {
        profile: profile.clone(),
        revision: profile_revision(profile)?,
    };
    let published = materialize_user_profile(&path, document)?;
    pl_tool::workspace::write_file_atomically(&path, content.as_bytes())
        .map_err(PureError::from)?;
    Ok(Some(published))
}

pub fn is_system_profile_id(profile_id: &str) -> Result<bool> {
    Ok(crate::agent::catalog::BUILTIN_CHILD_IDS.contains(&profile_id))
}

fn system_profiles(
    config: &StudioConfig,
    include_disabled: bool,
    native_check: NativeProfileCheck,
    builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
) -> AgentProfileCatalog {
    let mut catalog = AgentProfileCatalog::default();
    for definition in builtin_agents
        .definitions()
        .iter()
        .filter(|definition| {
            definition.identity.scope == crate::agent::definition::AgentDefinitionScope::Child
        })
        .filter(|definition| {
            include_disabled
                || !config
                    .disabled_system_agents
                    .contains(&definition.identity.id)
        })
    {
        match system_profile(definition, config, builtin_agents) {
            Ok(profile) => catalog.push_profile(
                profile,
                config,
                &super::AcpDefinitionsSnapshot::default(),
                native_check,
            ),
            Err(error) => {
                tracing::warn!(profile_id = %definition.identity.id, %error, "system Agent Profile is unavailable");
                catalog.diagnostics.push(AgentProfileDiagnostic {
                    path: PathBuf::from(format!("studio-builtin:{}", definition.identity.id)),
                    message: format!(
                        "Agent Profile `{}` is unavailable: {error}",
                        definition.identity.id
                    ),
                });
            }
        }
    }
    catalog
}

fn system_profile(
    definition: &crate::agent::catalog::BuiltinAgentDefinition,
    config: &StudioConfig,
    builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
) -> Result<AgentProfile> {
    let route = effective_system_profile_route(config, &definition.identity.id, builtin_agents)?;
    let agent = crate::agent::definition::ResolvedAgentDefinition::from_builtin(definition);
    let snapshot = AgentProfileSnapshot {
        profile_id: agent.identity().id.clone(),
        display_name: agent.display_name().to_owned(),
        description: agent.description().to_owned(),
        when_to_use: agent.when_to_use().to_owned(),
        system_instructions: agent.instructions().to_owned(),
        account_id: route.account_id.as_str().to_string(),
        model_id: route.model_id.clone(),
        effort: route
            .effort
            .as_ref()
            .map(|effort| effort.as_str().to_string()),
        source: "studio-builtin".to_string(),
        revision: agent.identity().revision.clone(),
        content_hash: String::new(),
        system: true,
        enabled: !config.disabled_system_agents.contains(&agent.identity().id),
        workspace_mode: agent.workspace_mode().ok_or_else(|| {
            PureError::ConfigError(format!(
                "child Agent `{}` has no workspace mode",
                definition.identity.id
            ))
        })?,
    };
    Ok(with_content_hash(snapshot).into())
}

pub(crate) fn system_agent_profile(
    config: &StudioConfig,
    profile_id: &str,
    builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
) -> Result<AgentProfile> {
    let definition = builtin_agents
        .definition(profile_id)
        .ok_or_else(|| PureError::ConfigError(format!("unknown bundled Agent `{profile_id}`")))?;
    if definition.identity.scope != crate::agent::definition::AgentDefinitionScope::Child {
        return Err(PureError::ConfigError(format!(
            "root Agent `{profile_id}` is not a configurable child Profile"
        )));
    }
    system_profile(definition, config, builtin_agents)
}

pub(crate) fn system_agent_profiles(
    config: &StudioConfig,
    builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
) -> Result<Vec<AgentProfile>> {
    builtin_agents
        .definitions()
        .iter()
        .filter(|definition| {
            definition.identity.scope == crate::agent::definition::AgentDefinitionScope::Child
        })
        .map(|definition| system_profile(definition, config, builtin_agents))
        .collect()
}

/// Resolves a builtin child selector without persisting an inherited value. An explicit invalid
/// selector remains authoritative; only an absent key inherits the current simple Mode route.
pub(crate) fn effective_system_profile_route(
    config: &StudioConfig,
    profile_id: &str,
    builtin_agents: &crate::agent::catalog::BuiltinAgentCatalog,
) -> Result<ModelRouteConfig> {
    let definition = builtin_agents
        .definition(profile_id)
        .ok_or_else(|| PureError::ConfigError(format!("unknown bundled Agent `{profile_id}`")))?;
    if definition.identity.scope != crate::agent::definition::AgentDefinitionScope::Child {
        return Err(PureError::ConfigError(format!(
            "root Agent `{profile_id}` has no child model route"
        )));
    }
    let role = AgentRoleId::new(profile_id.to_owned())?;
    Ok(config.models.routes.get(&role).cloned().unwrap_or(
        config
            .mode_model_route(&crate::mode::ThreadModeId::auto())?
            .clone(),
    ))
}

type ResultWithConfig<T> = std::result::Result<T, ConfigRuntimeError>;

struct CurrentUserProfile {
    profile: UserAgentProfile,
    revision: String,
}

fn read_user_profile(path: &Path) -> ResultWithConfig<Option<CurrentUserProfile>> {
    let bytes = match read_regular_file(path) {
        Ok(bytes) => bytes,
        Err(DocumentReadError::NotFound(_)) => return Ok(None),
        Err(DocumentReadError::Io(error)) => return Err(PureError::from(error).into()),
        Err(_) => {
            return Err(PureError::ConfigError(format!(
                "Agent Profile must be a regular file: {}",
                path.display()
            ))
            .into());
        }
    };
    let schema_error = |source, stage, error| {
        ConfigRuntimeError::Migration(crate::toml_schema::migration_error(
            path,
            "agent-profile",
            source,
            3,
            stage,
            error,
        ))
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| schema_error(None, "UTF-8", anyhow::Error::new(error)))?;
    let document = super::current_document::decode_profile(path, text)
        .map_err(ConfigRuntimeError::Migration)?;
    let profile = document
        .into_profile()
        .map_err(|error| schema_error(Some(3), "validate", error))?;
    let id = profile_file_id(path);
    id.and_then(|id| {
        validate_user_agent_profile_id(id)?;
        validate_user_profile_fields(id, &profile)
    })
    .map_err(|error| schema_error(Some(3), "validate", error.into()))?;
    let revision = profile_revision(&profile)?;
    Ok(Some(CurrentUserProfile { profile, revision }))
}

fn profile_revision(profile: &UserAgentProfile) -> Result<String> {
    let content = toml::to_string(profile).map_err(|error| {
        PureError::ConfigError(format!("failed to serialize Profile revision: {error}"))
    })?;
    Ok(any_agent::context::content_hash(content.as_bytes()))
}

fn profile_file_id(path: &Path) -> Result<&str> {
    path.file_stem()
        .and_then(|name| name.to_str())
        .ok_or_else(|| PureError::ConfigError("Agent Profile filename is not UTF-8".into()))
}

fn materialize_user_profile(path: &Path, document: CurrentUserProfile) -> Result<AgentProfile> {
    let CurrentUserProfile { profile, revision } = document;
    let profile_id = profile_file_id(path)?;
    let mut current = AgentProfile {
        definition: AgentDefinitionSnapshot {
            definition_id: profile_id.to_string(),
            display_name: profile.display_name,
            description: profile.description,
            when_to_use: profile.when_to_use,
            source: path.to_string_lossy().into_owned(),
            revision,
            content_hash: String::new(),
        },
        binding: profile.binding,
        system: false,
        enabled: profile.enabled,
        workspace_mode: profile.workspace_mode,
    };
    current.definition.content_hash = match &current.binding {
        AgentBinding::Native(_) => with_content_hash(current.freeze_native()?).content_hash,
        AgentBinding::Acp(_) => any_agent::context::content_hash(
            &serde_json::to_vec(&current).expect("Agent Profile must serialize"),
        ),
    };
    Ok(current)
}

pub(super) fn validate_user_profile(
    profile_id: &str,
    profile: &UserAgentProfile,
    config: &StudioConfig,
    definitions: &super::AcpDefinitionsSnapshot,
) -> Result<()> {
    validate_user_profile_fields(profile_id, profile)?;
    match &profile.binding {
        AgentBinding::Native(native) => {
            let route = native.route.as_ref().ok_or_else(|| {
                PureError::ConfigError("child Native Profile has no model route".into())
            })?;
            config
                .models
                .resolve_route(
                    AgentRoleId::new(profile_id)?,
                    &ModelRouteConfig {
                        account_id: AccountId::new(route.account_id.clone())?,
                        model_id: route.model_id.clone(),
                        effort: route.effort.clone().map(ReasoningEffort::new),
                    },
                )
                .map(|_| ())
        }
        AgentBinding::Acp(acp) => {
            let entry = definitions
                .definitions
                .get(&acp.account_id)
                .ok_or_else(|| {
                    PureError::ConfigError(format!("unknown ACP account `{}`", acp.account_id))
                })?;
            entry.definition.validate()
        }
    }
}

pub(super) fn validate_user_profile_fields(
    profile_id: &str,
    profile: &UserAgentProfile,
) -> Result<()> {
    validate_user_profile_metadata(profile_id, profile)?;
    match &profile.binding {
        AgentBinding::Native(native) => {
            let route = native.route.as_ref().ok_or_else(|| {
                PureError::ConfigError("child Native Profile has no model route".into())
            })?;
            AccountId::new(route.account_id.clone())?;
            if route.model_id.trim().is_empty()
                || native
                    .system_instructions
                    .as_deref()
                    .is_none_or(|value| value.trim().is_empty())
            {
                return Err(PureError::ConfigError(format!(
                    "Agent Profile `{profile_id}` requires Native model and instructions"
                )));
            }
        }
        AgentBinding::Acp(acp) => super::acp::validate_acp_account_id(&acp.account_id)?,
    }
    Ok(())
}

pub(super) fn validate_user_profile_metadata(
    profile_id: &str,
    profile: &UserAgentProfile,
) -> Result<()> {
    for (field, value) in [
        ("display_name", profile.display_name.as_str()),
        ("description", profile.description.as_str()),
        ("when_to_use", profile.when_to_use.as_str()),
    ] {
        if value.trim().is_empty() {
            return Err(PureError::ConfigError(format!(
                "Agent Profile `{profile_id}` has empty {field}"
            )));
        }
    }
    Ok(())
}

/// 校验 Agent Profile 稳定 ID：1..=64 个小写 ASCII 字母/数字/`-`/`_`。
///
/// 该函数由配置校验与配置迁移共用同一规则；不复制第二套命名约束，也不放宽到其它字符。
pub(super) fn validate_profile_id(profile_id: &str) -> Result<()> {
    let valid = !profile_id.is_empty()
        && profile_id.len() <= 64
        && profile_id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        });
    if valid {
        Ok(())
    } else {
        Err(PureError::ConfigError(format!(
            "invalid Agent Profile id `{profile_id}`; use 1-64 lowercase ASCII letters, digits, '-' or '_'"
        )))
    }
}

fn with_content_hash(mut snapshot: AgentProfileSnapshot) -> AgentProfileSnapshot {
    let mut hashable = snapshot.clone();
    hashable.content_hash.clear();
    snapshot.content_hash = any_agent::context::content_hash(
        &serde_json::to_vec(&hashable).expect("Agent Profile snapshot must serialize"),
    );
    snapshot
}

const fn default_true() -> bool {
    true
}

/// Returns the child-only view of the validated builtin declaration catalog.
pub fn system_profile_ids() -> Result<BTreeSet<String>> {
    Ok(crate::agent::catalog::BUILTIN_CHILD_IDS
        .iter()
        .map(|id| (*id).to_owned())
        .collect())
}

pub(crate) fn validate_user_agent_profile_id(profile_id: &str) -> Result<()> {
    validate_profile_id(profile_id)?;
    if profile_id == super::ROOT_AGENT_ROUTE_KEY
        || crate::agent::definition::is_root_definition_id(profile_id)
        || is_system_profile_id(profile_id)?
    {
        return Err(PureError::ConfigError(format!(
            "Agent Profile id `{profile_id}` is reserved"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DelegationMode;
    use pl_model::{config::AccountConfig, model::ModelDefinition};

    #[test]
    fn automatic_profile_diagnostics_exclude_unused_native_routes() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(dir.path());
        fs::create_dir(paths.agents_dir())?;
        let broken = paths.agents_dir().join("broken.toml");
        fs::write(&broken, "invalid TOML [")?;
        let mut config = StudioConfig::default_config()?;
        config.models.accounts.clear();
        let mut account = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Disabled preset",
                "http://127.0.0.1:1",
            ),
            vec![ModelDefinition::compatible("disabled")],
        );
        account.set_model_enabled("disabled", false)?;
        let account_id = AccountId::new("preset")?;
        config.models.accounts.insert(account_id.clone(), account);
        for route in config
            .models
            .routes
            .values_mut()
            .chain(config.mode_model_routes.values_mut())
        {
            *route = ModelRouteConfig {
                account_id: account_id.clone(),
                model_id: "disabled".into(),
                effort: None,
            };
        }
        assert!(matches!(
            AgentProfileCatalog::load_validated(&paths),
            Err(ConfigRuntimeError::Migration(_))
        ));
        let builtin_agents = crate::config::test_builtin_agents();
        let catalog =
            AgentProfileCatalog::discover(&paths, &config, &Default::default(), &builtin_agents);
        let automatic = catalog.executable(DelegationMode::Automatic)?;
        assert!(!automatic.profiles.is_empty());
        assert_eq!(automatic.diagnostics.len(), 1);
        assert_eq!(automatic.diagnostics[0].path, broken);
        let fixed = catalog.executable(DelegationMode::Profile)?;
        assert!(fixed.profiles.is_empty());
        assert!(fixed.diagnostics.len() > automatic.diagnostics.len());
        assert_eq!(catalog.diagnostics, fixed.diagnostics);
        Ok(())
    }
}
