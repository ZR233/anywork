use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use pl_protocol::{PureError, Result};

use super::scanning::{find_skill_files, metadata_from_file};
use super::util::platform_matches;
use super::{
    SkillCatalog, SkillMetadata, SkillSelectionRequest, SkillSelector, SkillSource, SkillSourceKind,
};
use crate::skill::SkillsConfig;

impl SkillCatalog {
    /// Discovers the effective Skills catalog for one workspace.
    ///
    /// Studio passes its product-owned system directory explicitly. Product-neutral
    /// callers pass `None` and never infer a system directory from the user home.
    /// Both use only the platform user home's standard `.agents/skills` directory.
    ///
    /// # Errors
    ///
    /// Returns an error when a source path cannot be resolved, the platform user
    /// home is unavailable, or the project Skills directory escapes the workspace.
    pub fn discover(
        workspace_root: &Path,
        config: &SkillsConfig,
        system_dir: Option<&Path>,
    ) -> Result<Self> {
        let sources = skill_sources(workspace_root, config, system_dir)?;
        Self::discover_from_sources(workspace_root, config, sources)
    }

    fn discover_from_sources(
        workspace_root: &Path,
        config: &SkillsConfig,
        sources: Vec<SkillSource>,
    ) -> Result<Self> {
        let project_dir = super::project_skills_dir(workspace_root, config)?;
        let mut warnings = Vec::new();
        let mut by_name: BTreeMap<String, (SkillMetadata, u16)> = BTreeMap::new();
        let disabled = config
            .disabled
            .iter()
            .map(|name| name.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();

        for source in sources {
            let files = find_skill_files(&source.root)?;
            for skill_file in files {
                match metadata_from_file(&skill_file, &source.root, source.kind) {
                    Ok(metadata) => {
                        if disabled.contains(&metadata.name.to_ascii_lowercase())
                            || !platform_matches(&metadata.platforms)
                        {
                            continue;
                        }
                        let key = metadata.name.to_ascii_lowercase();
                        let replace = by_name
                            .get(&key)
                            .is_none_or(|existing| source.priority < existing.1);
                        if replace {
                            by_name.insert(key, (metadata, source.priority));
                        }
                    }
                    Err(error) => warnings.push(error.to_string()),
                }
            }
        }

        Ok(Self {
            project_dir,
            skills: by_name
                .into_values()
                .map(|(metadata, _)| metadata)
                .collect(),
            warnings,
            complete: true,
        })
    }

    pub fn find(&self, name: &str) -> Option<&SkillMetadata> {
        self.skills
            .iter()
            .find(|skill| skill.name.eq_ignore_ascii_case(name))
    }

    pub fn project_skill(&self, name: &str) -> Option<&SkillMetadata> {
        self.find(name)
            .filter(|skill| skill.source == SkillSourceKind::Project)
    }
}

/// Resolves the ordered local read-only Skill sources shared by local and remote workspaces.
///
/// Sources are returned in winner priority order: the standard platform user directory,
/// the enabled Studio system directory, and configured external directories.
///
/// # Errors
///
/// Returns an error when the platform user home or an external directory cannot be resolved.
pub fn resolve_local_readonly_skill_sources(
    config: &SkillsConfig,
    system_dir: Option<&Path>,
    options: &super::SkillSearchOptions,
) -> Result<Vec<super::SkillDirectorySource>> {
    let user_dir = options
        .include_default_user_dir
        .then(super::util::agents_user_skills_dir)
        .transpose()?;
    let mut sources = resolve_local_readonly_skill_sources_with_user_dir(
        config,
        system_dir,
        user_dir.as_deref(),
    )?;
    for directory in &options.additional_dirs {
        super::util::validate_explicit_skill_directory(directory)?;
        sources.push(super::SkillDirectorySource::new(
            directory,
            SkillSourceKind::External,
        ));
    }
    Ok(sources)
}

/// Static instruction for using the host-owned Skills tools.
///
/// The catalog is discovered on demand and must not be copied into resident model
/// instructions. Candidate summaries are supplied per task and full content is loaded
/// only through `skill_view`.
pub const SKILLS_USAGE_INSTRUCTION: &str = "# Skills\n按当前任务需要调用 `skills_list` 查找候选；使用某项技能前，必须先用精确名称调用 `skill_view` 读取正文。目录会按需查询，不能假定常驻提示中包含技能清单。";

pub fn build_skill_suggestions_from_catalog(
    catalog: &SkillCatalog,
    query: &str,
    excluded_names: &[String],
) -> Option<String> {
    let selection = SkillSelector.select(
        &catalog.skills,
        SkillSelectionRequest {
            query,
            limit: 5,
            category: None,
            excluded_names,
            model_invocable_only: true,
        },
    );
    if selection.matches.is_empty() {
        return None;
    }

    let mut prompt = String::from(
        "<skill_suggestions>\n以下 skills 与当前任务的 name 或 description 存在确定性词法匹配；这些只是摘要，不代表正文已经加载：\n",
    );
    for skill in selection.matches {
        prompt.push_str(&format!(
            "- `{}`: {}\n",
            pl_skill_core::sanitize_single_line(&skill.name),
            model_description(&skill.description)
        ));
    }
    prompt.push_str(
        "如需使用其中某个 skill，必须先以精确 name 调用 `skill_view`。已由用户直接加载的 skill 不要重复调用。\n</skill_suggestions>",
    );
    Some(prompt)
}

fn model_description(description: &str) -> String {
    const MAX_CHARS: usize = 500;
    const ELLIPSIS_CHARS: usize = 3;

    let normalized = pl_skill_core::sanitize_single_line(description);
    if normalized.chars().count() <= MAX_CHARS {
        return normalized;
    }
    let mut truncated = normalized
        .chars()
        .take(MAX_CHARS - ELLIPSIS_CHARS)
        .collect::<String>();
    truncated.push_str("...");
    truncated
}

pub(super) fn skill_sources(
    workspace_root: &Path,
    config: &SkillsConfig,
    system_dir: Option<&Path>,
) -> Result<Vec<SkillSource>> {
    let readonly_sources =
        resolve_local_readonly_skill_sources(config, system_dir, &Default::default())?;
    skill_sources_from_readonly(workspace_root, config, readonly_sources)
}

fn skill_sources_from_readonly(
    workspace_root: &Path,
    config: &SkillsConfig,
    readonly_sources: Vec<super::SkillDirectorySource>,
) -> Result<Vec<SkillSource>> {
    let mut sources = vec![SkillSource {
        root: super::project_skills_dir(workspace_root, config)?,
        kind: SkillSourceKind::Project,
        priority: 0,
    }];
    for (index, source) in readonly_sources.into_iter().enumerate() {
        let priority = u16::try_from(index + 1).map_err(|_| {
            PureError::ConfigError("too many local read-only Skill sources to rank".to_string())
        })?;
        sources.push(SkillSource {
            root: source.root,
            kind: source.source,
            priority,
        });
    }
    Ok(sources)
}

fn resolve_local_readonly_skill_sources_with_user_dir(
    config: &SkillsConfig,
    system_dir: Option<&Path>,
    user_dir: Option<&Path>,
) -> Result<Vec<super::SkillDirectorySource>> {
    let mut sources = Vec::new();
    if let Some(user_dir) = user_dir {
        sources.push(super::SkillDirectorySource::new(
            user_dir,
            SkillSourceKind::User,
        ));
    }
    if config.system.enabled
        && let Some(root) = system_dir
    {
        sources.push(super::SkillDirectorySource::new(
            root,
            SkillSourceKind::System,
        ));
    }
    for external_dir in &config.external_dirs {
        sources.push(super::SkillDirectorySource::new(
            super::provider::external_source_root(external_dir)?,
            SkillSourceKind::External,
        ));
    }
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readonly_sources_have_one_standard_user_source_and_keep_priority_order() {
        let home = Path::new("/isolated-home");
        let user_dir = super::super::util::agents_user_skills_dir_from_home(home);
        let system_dir = Path::new("/studio/studio/skills/.system");
        let config = SkillsConfig {
            external_dirs: vec!["/extra/skills".into()],
            ..SkillsConfig::default()
        };

        let sources = resolve_local_readonly_skill_sources_with_user_dir(
            &config,
            Some(system_dir),
            Some(&user_dir),
        )
        .unwrap();

        assert_eq!(
            sources,
            [
                super::super::SkillDirectorySource::new(
                    "/isolated-home/.agents/skills",
                    SkillSourceKind::User
                ),
                super::super::SkillDirectorySource::new(
                    "/studio/studio/skills/.system",
                    SkillSourceKind::System
                ),
                super::super::SkillDirectorySource::new("/extra/skills", SkillSourceKind::External),
            ]
        );
    }

    #[test]
    fn source_priority_is_project_then_user_then_system_then_external() {
        let root = tempfile::tempdir().unwrap();
        let mut sources = Vec::new();
        for (index, kind) in [
            SkillSourceKind::Project,
            SkillSourceKind::User,
            SkillSourceKind::System,
            SkillSourceKind::External,
        ]
        .into_iter()
        .enumerate()
        {
            let source = root.path().join(index.to_string());
            let skill = source.join("shared");
            std::fs::create_dir_all(&skill).unwrap();
            std::fs::write(
                skill.join("SKILL.md"),
                format!("---\nname: shared\ndescription: {kind:?}\n---\n"),
            )
            .unwrap();
            sources.push(SkillSource {
                root: source,
                kind,
                priority: index as u16,
            });
        }

        for (winner_index, expected) in [
            SkillSourceKind::Project,
            SkillSourceKind::User,
            SkillSourceKind::System,
            SkillSourceKind::External,
        ]
        .into_iter()
        .enumerate()
        {
            let catalog = SkillCatalog::discover_from_sources(
                root.path(),
                &SkillsConfig::default(),
                sources[winner_index..].to_vec(),
            )
            .unwrap();

            assert_eq!(catalog.find("shared").unwrap().source, expected);
        }
    }
}
