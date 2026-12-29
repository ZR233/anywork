mod config;
mod tools;
pub use config::{SkillSearchOptions, SkillsConfig, SystemSkillsConfig};
pub use tools::*;

mod catalog;
mod provider;
mod raw;
mod scanning;
mod selection;
mod util;

use std::path::{Path, PathBuf};

use pl_protocol::{PureError, Result};
use serde::{Deserialize, Serialize};

pub use catalog::build_skill_suggestions_from_catalog;
pub use catalog::resolve_local_readonly_skill_sources;
pub use provider::{
    ExecutorSkillProvider, FileSystemSkillProvider, FrozenSkillCatalog, SkillCandidate,
    SkillDefinition, SkillDirectorySource, SkillDirectoryTarget, SkillDiscoveryReport,
    SkillDiscoverySourceSummary, SkillDiscoverySources, SkillInvocationPolicy, SkillLoadInvocation,
    SkillProvider, SkillProviderId, SkillProviderInvalidator, SkillProviderObservation,
    SkillProviderRegistration, SkillProviderRequest, SkillRegistry, SkillResourceBase,
    SkillSummary, SkillUserInvocationLoad, SkillWinnerSummary, discover_local_skills,
    local_skill_registry, user_skill_instruction,
};
pub use raw::{
    RawDocument, content_revision, read_raw_document_at, scan_raw_document_dirs,
    scan_raw_documents, validate_builtin_skill_tree,
};
pub use scanning::{
    list_support_files, project_skill_dir_for_create, read_skill_file, support_file_path,
    validate_skill_document,
};
pub use selection::{SkillSelection, SkillSelectionRequest, SkillSelector};

pub const SKILL_FILE_NAME: &str = "SKILL.md";
pub const USAGE_FILE_NAME: &str = ".usage.json";
pub const SKILL_VIEW_PRESENTATION: &str = "builtin.skill_view@1";
const MAX_SKILL_SCAN_DEPTH: usize = 5;
const ALLOWED_SUPPORT_DIRS: &[&str] = &["references", "templates", "scripts", "assets"];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillSourceKind {
    Project,
    User,
    System,
    External,
}

impl SkillSourceKind {
    /// 返回持久化激活和来源标识使用的名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
            Self::System => "system",
            Self::External => "external",
        }
    }
}

/// Successful skill activation fact for a session.
///
/// Emitted when `skill_view` or a direct user gesture successfully loads a
/// Skill and that content has entered the model-visible context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillActivation {
    pub name: String,
    pub source: String,
    pub provider_id: String,
    pub resource_base: SkillActivationResourceBase,
    pub turn_id: String,
    pub cause: SkillActivationCause,
    pub activated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
pub enum SkillActivationResourceBase {
    Directory { path: String },
    Url { url: String },
    Opaque { description: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind",
    deny_unknown_fields
)]
pub enum SkillActivationCause {
    Tool { tool_call_id: String },
    UserGesture { invocation_id: String },
}

impl SkillActivation {
    /// Returns the cause-specific identity used to build the durable Item ID.
    pub fn item_identity(&self) -> &str {
        match &self.cause {
            SkillActivationCause::Tool { tool_call_id } => tool_call_id,
            SkillActivationCause::UserGesture { invocation_id } => invocation_id,
        }
    }

    /// Returns the local directory when the activation uses a directory resource base.
    pub fn directory_path(&self) -> Option<&str> {
        match &self.resource_base {
            SkillActivationResourceBase::Directory { path } => Some(path),
            SkillActivationResourceBase::Url { .. }
            | SkillActivationResourceBase::Opaque { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillMetadata {
    pub name: String,
    pub description: String,
    pub category: Option<String>,
    pub platforms: Vec<String>,
    pub source: SkillSourceKind,
    #[serde(skip)]
    pub path: PathBuf,
    pub provider_id: SkillProviderId,
    pub invocation: SkillInvocationPolicy,
    pub resource_base: SkillResourceBase,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillFile {
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillCatalog {
    pub project_dir: PathBuf,
    pub skills: Vec<SkillMetadata>,
    pub warnings: Vec<String>,
    #[serde(default = "default_complete")]
    pub complete: bool,
}

/// Serializable Provider-neutral catalog projection for UI and HTTP consumers.
pub type SkillCatalogSnapshot = SkillCatalog;

impl From<SkillMetadata> for SkillSummary {
    fn from(metadata: SkillMetadata) -> Self {
        Self {
            name: metadata.name,
            description: metadata.description,
            category: metadata.category,
            platforms: metadata.platforms,
            source: metadata.source,
            provider_id: metadata.provider_id,
            invocation: metadata.invocation,
            resource_base: metadata.resource_base,
        }
    }
}

impl From<SkillSummary> for SkillMetadata {
    fn from(summary: SkillSummary) -> Self {
        let path = match &summary.resource_base {
            SkillResourceBase::Directory { path } => path.clone(),
            SkillResourceBase::Url { .. } | SkillResourceBase::Opaque { .. } => PathBuf::new(),
        };
        Self {
            name: summary.name,
            description: summary.description,
            category: summary.category,
            platforms: summary.platforms,
            source: summary.source,
            path,
            provider_id: summary.provider_id,
            invocation: summary.invocation,
            resource_base: summary.resource_base,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillUsage {
    pub created_by: String,
    pub views: u64,
    pub uses: u64,
    pub patches: u64,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_viewed_at: Option<i64>,
    pub pinned: bool,
}

#[derive(Debug, Clone)]
pub(super) struct SkillSource {
    pub(super) root: PathBuf,
    pub(super) kind: SkillSourceKind,
    pub(super) priority: u16,
}

const fn default_complete() -> bool {
    true
}

impl SkillUsage {
    pub fn agent_created(now: i64) -> Self {
        Self {
            created_by: "agent".to_string(),
            views: 0,
            uses: 0,
            patches: 0,
            created_at: now,
            updated_at: now,
            last_viewed_at: None,
            pinned: false,
        }
    }
}

pub fn validate_skills_config(config: &SkillsConfig) -> Result<()> {
    if config.project_dir.trim().is_empty() {
        return Err(PureError::ConfigError(
            "skills.project_dir must not be empty".to_string(),
        ));
    }
    if util::safe_relative_path(&config.project_dir).is_err() {
        return Err(PureError::ConfigError(
            "skills.project_dir must be a relative path inside the workspace".to_string(),
        ));
    }
    for disabled in &config.disabled {
        validate_skill_name(disabled)?;
    }
    Ok(())
}

pub fn project_skills_dir(workspace_root: &Path, config: &SkillsConfig) -> Result<PathBuf> {
    let relative = util::safe_relative_path(&config.project_dir)?;
    if !workspace_root.exists() {
        return Ok(workspace_root.join(relative));
    }
    crate::workspace::ToolPathPolicy::new(workspace_root.to_path_buf(), false, "skills")?
        .resolve_for_write(&config.project_dir)
}

pub fn validate_skill_name(name: &str) -> Result<()> {
    pl_skill_core::validate_document_name(name)
        .map_err(|source| PureError::ConfigError(source.into_message()))
}

pub fn bump_project_view(project_dir: &Path, skill: &SkillMetadata) -> Result<()> {
    if skill.source != SkillSourceKind::Project {
        return Ok(());
    }
    util::validate_usage_write(project_dir, &skill.path)?;
    let now = crate::unix_seconds();
    let mut usage =
        util::load_usage(&skill.path)?.unwrap_or_else(|| SkillUsage::agent_created(now));
    usage.views += 1;
    usage.uses += 1;
    usage.updated_at = now;
    usage.last_viewed_at = Some(now);
    util::save_usage(project_dir, &skill.path, &usage)
}

pub fn mark_project_skill_created(project_dir: &Path, skill_dir: &Path) -> Result<()> {
    util::save_usage(
        project_dir,
        skill_dir,
        &SkillUsage::agent_created(crate::unix_seconds()),
    )
}

pub fn bump_project_patch(project_dir: &Path, skill_dir: &Path) -> Result<()> {
    util::validate_usage_write(project_dir, skill_dir)?;
    let now = crate::unix_seconds();
    let mut usage = util::load_usage(skill_dir)?.unwrap_or_else(|| SkillUsage::agent_created(now));
    usage.patches += 1;
    usage.updated_at = now;
    util::save_usage(project_dir, skill_dir, &usage)
}
