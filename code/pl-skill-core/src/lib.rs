use std::path::{Component, Path, PathBuf};

use gray_matter::{Matter, engine::YAML};
use serde::{Deserialize, Serialize};

pub const SKILL_FILE_NAME: &str = "SKILL.md";
pub const DEFAULT_ALLOWED_SUPPORT_DIRS: &[&str] = &["references", "templates", "scripts", "assets"];

pub type SkillCoreResult<T> = Result<T, SkillCoreError>;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SkillCoreError {
    message: String,
}

impl SkillCoreError {
    pub fn new(message: impl std::fmt::Display) -> Self {
        Self {
            message: message.to_string(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn into_message(self) -> String {
        self.message
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillFrontmatter {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default, rename = "disable-model-invocation")]
    pub disable_model_invocation: bool,
    #[serde(default = "default_user_invocable", rename = "user-invocable")]
    pub user_invocable: bool,
    #[serde(default)]
    pub metadata: SkillFrontmatterMetadata,
}

const fn default_user_invocable() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillFrontmatterMetadata {
    #[serde(default, rename = "short-description")]
    pub short_description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDocument {
    pub frontmatter: SkillFrontmatter,
    pub body: String,
}

pub fn parse_skill_document(content: &str) -> SkillCoreResult<SkillDocument> {
    let normalized = content.strip_prefix('\u{feff}').unwrap_or(content);
    let parsed = Matter::<YAML>::new()
        .parse::<SkillFrontmatter>(normalized)
        .map_err(|error| {
            SkillCoreError::new(format!("failed to parse skill frontmatter: {error}"))
        })?;
    let frontmatter = parsed
        .data
        .ok_or_else(|| SkillCoreError::new("skill must start with YAML frontmatter"))?;
    Ok(SkillDocument {
        frontmatter,
        body: parsed.content,
    })
}

pub fn parse_skill_frontmatter(content: &str) -> SkillCoreResult<SkillFrontmatter> {
    Ok(parse_skill_document(content)?.frontmatter)
}

/// Validates a document name that doubles as a single directory segment.
///
/// This is the shared Skill name rule: 1..=64 ASCII alphanumeric characters or
/// `-`, `_` and `.`, with no path separators and never the relative components
/// `.` or `..`. Surrounding whitespace is ignored by the check. This is pure
/// validation; it carries no filesystem, activation or permission semantics.
pub fn validate_document_name(name: &str) -> SkillCoreResult<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(SkillCoreError::new("skill name must not be empty"));
    }
    if name.chars().count() > 64 {
        return Err(SkillCoreError::new(
            "skill name must be at most 64 characters",
        ));
    }
    if matches!(name, "." | "..") {
        return Err(SkillCoreError::new(format!(
            "skill name must be a single path segment: {name}"
        )));
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(SkillCoreError::new(format!(
            "skill name contains unsupported characters: {name}"
        )));
    }
    Ok(())
}

pub fn category_path(category: &str) -> Result<PathBuf, SkillCoreError> {
    let path = safe_relative_path(category.trim())?;
    if path.components().any(|part| {
        !part.as_os_str().to_str().is_some_and(|part| {
            part.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        })
    }) {
        return Err(SkillCoreError::new(format!(
            "skill category contains unsupported characters: {category}"
        )));
    }
    Ok(path)
}
/// Selects format constraints without imposing discovery or invocation policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentPolicy {
    /// Ordinary Skills allow an empty body and case-insensitive expected names.
    Skill,
    /// Builtin Skills also require exact directory identity.
    BuiltinSkill,
    /// Internal instructions require exact identity and nonempty markdown.
    Instruction,
}

/// Decodes and validates a Skill-format document using the caller's format policy.
pub fn decode_document(
    content: &str,
    expected_name: Option<&str>,
    policy: DocumentPolicy,
) -> SkillCoreResult<SkillDocument> {
    let mut document = parse_skill_document(content)?;
    let metadata = &mut document.frontmatter;
    validate_document_name(&metadata.name)?;
    if let Some(expected) = expected_name {
        let matches = match policy {
            DocumentPolicy::Skill => metadata.name.eq_ignore_ascii_case(expected),
            DocumentPolicy::BuiltinSkill | DocumentPolicy::Instruction => metadata.name == expected,
        };
        if !matches {
            return Err(SkillCoreError::new(format!(
                "skill frontmatter name '{}' does not match target '{expected}'",
                metadata.name
            )));
        }
    }
    metadata.description = metadata.description.trim().into();
    if metadata.description.is_empty() {
        return Err(SkillCoreError::new("skill description must not be empty"));
    }
    if policy == DocumentPolicy::Instruction {
        if document.body.trim().is_empty() {
            return Err(SkillCoreError::new("skill body must not be empty"));
        }
    } else {
        validate_char_len(&metadata.description, 1024, "skill description")?;
        if let Some(category) = &mut metadata.category {
            category_path(category)?;
            *category = category.trim().into();
        }
    }
    document.body = document.body.trim().into();
    Ok(document)
}

pub fn sanitize_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn optional_single_line(raw: impl AsRef<str>) -> Option<String> {
    let value = sanitize_single_line(raw.as_ref());
    (!value.is_empty()).then_some(value)
}

pub fn required_single_line(value: Option<String>, field: &'static str) -> SkillCoreResult<String> {
    let value = value.ok_or_else(|| SkillCoreError::new(format!("missing field `{field}`")))?;
    let value = sanitize_single_line(&value);
    if value.is_empty() {
        Err(SkillCoreError::new(format!("missing field `{field}`")))
    } else {
        Ok(value)
    }
}

pub fn validate_char_len(value: &str, max: usize, field: &'static str) -> SkillCoreResult<()> {
    if value.chars().count() <= max {
        Ok(())
    } else {
        Err(SkillCoreError::new(format!(
            "invalid {field}: must be at most {max} characters"
        )))
    }
}

pub fn safe_relative_path(path: &str) -> SkillCoreResult<PathBuf> {
    let mut result = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => result.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SkillCoreError::new(format!(
                    "path must be relative and stay inside its root: {path}"
                )));
            }
        }
    }
    if result.as_os_str().is_empty() {
        return Err(SkillCoreError::new("path must not be empty"));
    }
    Ok(result)
}

pub fn support_file_path(path: &str, allowed_prefixes: &[&str]) -> SkillCoreResult<PathBuf> {
    let relative = safe_relative_path(path)?;
    let first = relative
        .components()
        .next()
        .and_then(|component| match component {
            Component::Normal(part) => part.to_str(),
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => None,
        })
        .ok_or_else(|| SkillCoreError::new("support file path must not be empty"))?;
    if !allowed_prefixes.contains(&first) {
        return Err(SkillCoreError::new(format!(
            "support file path must start with one of: {}",
            allowed_prefixes.join(", ")
        )));
    }
    Ok(relative)
}

pub fn resolve_support_file_path(
    skill_dir: &Path,
    relative: &str,
    allowed_prefixes: &[&str],
) -> SkillCoreResult<PathBuf> {
    let relative = support_file_path(relative, allowed_prefixes)?;
    Ok(skill_dir.join(relative))
}

pub fn resolve_canonical_support_file_path(
    skill_dir: &Path,
    relative: &str,
    allowed_prefixes: &[&str],
) -> SkillCoreResult<PathBuf> {
    let candidate = resolve_support_file_path(skill_dir, relative, allowed_prefixes)?;
    let skill_dir = canonicalize_existing(skill_dir, "skill directory")?;
    let canonical = canonicalize_existing(&candidate, "support file")?;
    if canonical.starts_with(&skill_dir) {
        Ok(canonical)
    } else {
        Err(SkillCoreError::new(format!(
            "support file path '{}' escapes the skill directory",
            candidate.display()
        )))
    }
}

fn canonicalize_existing(path: &Path, label: &str) -> SkillCoreResult<PathBuf> {
    std::fs::canonicalize(path).map_err(|error| {
        SkillCoreError::new(format!(
            "failed to resolve {label} '{}': {error}",
            path.display()
        ))
    })
}

pub fn normalized_platforms(platforms: Vec<String>) -> Vec<String> {
    platforms
        .into_iter()
        .map(|platform| normalize_platform(&platform))
        .filter(|platform| !platform.is_empty())
        .collect()
}

fn normalize_platform(platform: &str) -> String {
    match platform.trim().to_ascii_lowercase().as_str() {
        "win" | "windows" => "windows".to_string(),
        "mac" | "macos" | "darwin" => "macos".to_string(),
        "linux" => "linux".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_instruction(content: &str, name: Option<&str>) -> SkillCoreResult<SkillDocument> {
        decode_document(content, name, DocumentPolicy::Instruction)
    }

    const DOCUMENT: &str =
        "---\nname: host-contract\ndescription:  Host contract  \n---\n\n# Host\n\nBody.\n\n";

    #[test]
    fn document_name_follows_the_shared_skill_rule() {
        for name in [
            "host-contract",
            "Role_Main",
            "a.b",
            "a".repeat(64).as_str(),
            "  padded  ",
        ] {
            validate_document_name(name).unwrap();
        }
        for name in ["", "   ", "a/b", "a\\b", ".", "..", "a b", "技能"] {
            assert!(validate_document_name(name).is_err(), "{name:?}");
        }
        assert!(validate_document_name(&"a".repeat(65)).is_err());
    }

    #[test]
    fn validated_document_trims_description_and_body() {
        let document = decode_instruction(DOCUMENT, Some("host-contract")).unwrap();
        assert_eq!(document.frontmatter.name, "host-contract");
        assert_eq!(document.frontmatter.description, "Host contract");
        assert_eq!(document.body, "# Host\n\nBody.");
        let bom = format!("\u{feff}{DOCUMENT}");
        let document = decode_instruction(&bom, Some("host-contract")).unwrap();
        assert_eq!(document.frontmatter.name, "host-contract");
    }

    #[test]
    fn validated_document_requires_exact_expected_name() {
        decode_instruction(DOCUMENT, None).unwrap();
        decode_instruction(DOCUMENT, Some("host-contract")).unwrap();
        assert!(decode_instruction(DOCUMENT, Some("Host-Contract")).is_err());
        assert!(decode_instruction(DOCUMENT, Some("other")).is_err());
    }

    #[test]
    fn validated_document_rejects_invalid_name_description_and_body() {
        assert!(
            decode_instruction("---\nname: Bad Name\ndescription: d\n---\nbody\n", None).is_err()
        );
        assert!(decode_instruction("---\nname: ok\ndescription:   \n---\nbody\n", None).is_err());
        assert!(decode_instruction("---\nname: ok\ndescription: d\n---\n \n", None).is_err());
        assert!(decode_instruction("# no frontmatter\n", None).is_err());
    }
}
