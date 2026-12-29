use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pl_model::protocol::WireApi;
use pl_tool::skill::{read_raw_document_at, scan_raw_document_dirs};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{DelegationPreference, PureError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendKind {
    Native,
    Acp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinRoleKey {
    RootMain,
    RootFeishu,
    Executor,
    Explorer,
    Reviewer,
    WorktreeExecutor,
}

impl BuiltinRoleKey {
    const ALL: [Self; 6] = [
        Self::RootMain,
        Self::RootFeishu,
        Self::Executor,
        Self::Explorer,
        Self::Reviewer,
        Self::WorktreeExecutor,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RootMain => "root:main",
            Self::RootFeishu => "root:feishu",
            Self::Executor => "executor",
            Self::Explorer => "explorer",
            Self::Reviewer => "reviewer",
            Self::WorktreeExecutor => "worktree_executor",
        }
    }

    pub fn from_agent_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StandalonePurpose {
    Compaction,
    PermissionReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AcpHostToolSlot {
    RunCode,
    PlanRead,
    Mcp,
    PlanInteraction,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstructionCapabilities<'a> {
    pub delegation_available: bool,
    pub skills_enabled: bool,
    /// Only lookup eligibility by exact name. No catalog text is trusted guidance.
    pub skills: Option<&'a pl_tool::skill::SkillCatalog>,
    pub non_interactive: bool,
}

impl<'a> InstructionCapabilities<'a> {
    pub(crate) fn for_native(
        has_tool: impl Fn(&str) -> bool,
        catalog: Option<&'a pl_tool::skill::SkillCatalog>,
        non_interactive: bool,
    ) -> Self {
        let skills_enabled = has_tool("skill_view") && has_tool("skills_list");
        Self {
            delegation_available: has_tool("spawn_agent"),
            skills_enabled,
            skills: catalog,
            non_interactive,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionDocument {
    pub name: String,
    pub description: String,
    pub body: Arc<str>,
    pub revision: String,
}

/// A validated instance of the installed instruction resources. Rendering never reads disk.
#[derive(Debug, Clone)]
pub struct InstructionCatalog {
    manifest: InstructionManifest,
    documents: BTreeMap<String, InstructionDocument>,
    revision: String,
}

impl InstructionCatalog {
    pub fn load_from_dir(instructions_dir: &Path) -> Result<Self> {
        // Do not let a trailing separator or `/.` make symlink_metadata follow the last
        // component on Unix. Components preserve `..` and do not resolve any links.
        let instructions_path = instructions_dir.components().collect::<PathBuf>();
        let instructions_dir = instructions_path.as_path();
        check_file_type(instructions_dir, true)?;
        let manifest_path = instructions_dir.join("manifest.toml");
        check_file_type(&manifest_path, false)?;
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|error| load_error(&manifest_path, error))?;
        let manifest: InstructionManifest =
            toml::from_str(&raw).map_err(|error| load_error(&manifest_path, error))?;
        if manifest.schema_version != 2 {
            return Err(load_error(
                &manifest_path,
                format_args!(
                    "unsupported schema_version {}; expected 2",
                    manifest.schema_version
                ),
            ));
        }

        let referenced = manifest
            .referenced_documents()
            .map_err(|error| load_error(&manifest_path, error))?;
        let scanned = scan_raw_document_dirs(instructions_dir)
            .map_err(|error| load_error(instructions_dir, error))?;
        let actual: BTreeSet<&str> = scanned.iter().map(String::as_str).collect();
        let missing: Vec<_> = referenced.difference(&actual).copied().collect();
        let unreferenced: Vec<_> = actual.difference(&referenced).copied().collect();
        if !missing.is_empty() || !unreferenced.is_empty() {
            return Err(load_error(
                &manifest_path,
                format_args!(
                    "instruction directory mismatch: missing {missing:?}; unreferenced {unreferenced:?}"
                ),
            ));
        }

        let mut documents = BTreeMap::new();
        for name in referenced {
            let doc = read_raw_document_at(instructions_dir, name)
                .map_err(|error| load_error(&instructions_dir.join(name), error))?;
            documents.insert(
                doc.metadata.name.clone(),
                InstructionDocument {
                    name: doc.metadata.name,
                    description: doc.metadata.description,
                    body: doc.body,
                    revision: doc.revision,
                },
            );
        }

        let mut hash = Sha256::new();
        // Frame each field to make the byte stream unambiguous, and hash the actual file bytes.
        let mut hash_field = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        };
        hash_field(raw.as_bytes());
        for (name, doc) in &documents {
            hash_field(name.as_bytes());
            hash_field(doc.revision.as_bytes());
        }
        Ok(Self {
            manifest,
            documents,
            revision: hex::encode(hash.finalize()),
        })
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn document(&self, name: &str) -> Option<&InstructionDocument> {
        self.documents.get(name)
    }

    pub fn render_base(
        &self,
        backend: BackendKind,
        protocol: Option<WireApi>,
        general_override: Option<&str>,
        delegation_available: bool,
    ) -> String {
        let manifest = &self.manifest;
        let protocol: &[String] = match (backend, protocol) {
            (BackendKind::Native, Some(WireApi::Responses)) => &manifest.protocol.responses,
            (BackendKind::Native, Some(WireApi::ChatCompletions)) => {
                &manifest.protocol.chat_completions
            }
            (BackendKind::Native, Some(WireApi::GeminiGenerateContent)) => {
                &manifest.protocol.gemini
            }
            (BackendKind::Acp, _) | (_, None) => &[],
        };
        let general_override = general_override
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let default: &[String] = if general_override.is_none() {
            &manifest.base.default
        } else {
            &[]
        };
        let delegation: &[String] = if delegation_available {
            manifest.capability.delegation.for_backend(backend)
        } else {
            &[]
        };

        let mut seen = BTreeSet::new();
        let blocks = manifest
            .base
            .required
            .iter()
            .chain(manifest.backend.for_backend(backend))
            .chain(protocol)
            .chain(default)
            .filter(|name| seen.insert(name.as_str()))
            .map(|name| self.documents[name].body.as_ref())
            .chain(general_override);
        let mut text = String::new();
        for block in blocks {
            super::append_instruction(&mut text, block);
        }
        for block in delegation
            .iter()
            .filter(|name| seen.insert(name.as_str()))
            .map(|name| self.documents[name].body.as_ref())
        {
            super::append_instruction(&mut text, block);
        }
        text
    }

    pub fn role_body(&self, role: BuiltinRoleKey) -> String {
        let roles = &self.manifest.role;
        self.render(match role {
            BuiltinRoleKey::RootMain => &roles.root_main,
            BuiltinRoleKey::RootFeishu => &roles.root_feishu,
            BuiltinRoleKey::Executor => &roles.executor,
            BuiltinRoleKey::Explorer => &roles.explorer,
            BuiltinRoleKey::Reviewer => &roles.reviewer,
            BuiltinRoleKey::WorktreeExecutor => &roles.worktree_executor,
        })
    }

    pub(crate) fn render_role_guidance(
        &self,
        role_id: &str,
        caps: InstructionCapabilities<'_>,
    ) -> Option<String> {
        if BuiltinRoleKey::from_agent_id(role_id) != Some(BuiltinRoleKey::RootMain) {
            return None;
        }
        let text = self.skill_hints(caps, |scope| match scope {
            HintScope::Main => true,
            HintScope::DelegatingMain => caps.delegation_available,
            _ => false,
        });
        (!text.is_empty()).then_some(text)
    }

    pub(crate) fn render_skills(
        &self,
        caps: InstructionCapabilities<'_>,
        default_base: bool,
    ) -> String {
        if !caps.skills_enabled {
            return String::new();
        }
        let mut text = self.skills_usage();
        let hints = self.skill_hints(caps, |scope| match scope {
            HintScope::All => true,
            HintScope::DefaultBase => default_base,
            _ => false,
        });
        super::append_instruction(&mut text, &hints);
        text
    }

    pub fn skills_usage(&self) -> String {
        self.render(&self.manifest.capability.skills)
    }

    fn skill_hints(
        &self,
        caps: InstructionCapabilities<'_>,
        applies: impl Fn(HintScope) -> bool,
    ) -> String {
        let Some(skills) = caps.skills.filter(|_| caps.skills_enabled) else {
            return String::new();
        };
        self.render(
            self.manifest
                .skill_guidance
                .iter()
                .filter(|hint| {
                    applies(hint.scope)
                        && skills
                            .find(&hint.name)
                            .is_some_and(|skill| skill.invocation.model_invocable)
                })
                .map(|hint| &hint.document),
        )
    }

    pub fn delegation_preference(&self, pref: DelegationPreference) -> String {
        let delegation = &self.manifest.delegation;
        self.render(match pref {
            DelegationPreference::Fast => &delegation.fast,
            DelegationPreference::Balanced => &delegation.balanced,
            DelegationPreference::Economy => &delegation.economy,
        })
    }

    pub fn mode_body(&self, mode_id: &str) -> Option<String> {
        (mode_id == "mode.auto").then(|| self.render(&self.manifest.mode.auto))
    }

    pub fn session_non_interactive(&self) -> String {
        self.render(&self.manifest.session.non_interactive)
    }

    pub fn acp_host_tool(&self, slot: AcpHostToolSlot) -> String {
        let acp = &self.manifest.acp_host;
        self.render(match slot {
            AcpHostToolSlot::RunCode => &acp.run_code,
            AcpHostToolSlot::PlanRead => &acp.plan_read,
            AcpHostToolSlot::Mcp => &acp.mcp,
            AcpHostToolSlot::PlanInteraction => &acp.plan_interaction,
        })
    }

    pub fn standalone(&self, purpose: StandalonePurpose) -> String {
        let standalone = &self.manifest.standalone;
        self.render(match purpose {
            StandalonePurpose::Compaction => &standalone.compaction,
            StandalonePurpose::PermissionReview => &standalone.permission_review,
        })
    }

    fn render<'a>(&self, names: impl IntoIterator<Item = &'a String>) -> String {
        let mut text = String::new();
        for name in names {
            super::append_instruction(&mut text, &self.documents[name].body);
        }
        text
    }
}

fn load_error(path: &Path, error: impl std::fmt::Display) -> PureError {
    PureError::ConfigError(format!(
        "instruction resources at {}: {error}",
        path.display()
    ))
}

fn check_file_type(path: &Path, directory: bool) -> Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|error| load_error(path, error))?;
    let symlink_or_reparse = metadata.file_type().is_symlink();
    #[cfg(windows)]
    let symlink_or_reparse = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        symlink_or_reparse || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    if symlink_or_reparse {
        return Err(load_error(
            path,
            "symlinks and reparse points are not allowed",
        ));
    }
    if (directory && !metadata.is_dir()) || (!directory && !metadata.is_file()) {
        return Err(load_error(
            path,
            if directory {
                "expected a directory"
            } else {
                "expected a regular file"
            },
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstructionManifest {
    schema_version: u32,
    base: BaseSlots,
    backend: BackendSlots,
    protocol: ProtocolSlots,
    capability: CapabilitySlots,
    role: RoleSlots,
    skill_guidance: Vec<SkillHint>,
    delegation: DelegationSlots,
    mode: ModeSlots,
    session: SessionSlots,
    acp_host: AcpHostSlots,
    standalone: StandaloneSlots,
}

impl InstructionManifest {
    fn referenced_documents(&self) -> std::result::Result<BTreeSet<&str>, String> {
        // Alternatives in the same family are never joined, so they can share a document
        // (e.g. tagged channels for Chat Completions and Gemini, or common delegation guidance).
        let base = [
            ("base.required", &self.base.required),
            ("base.default", &self.base.default),
            ("capability.skills", &self.capability.skills),
            ("mode.mode.auto", &self.mode.auto),
            ("session.non-interactive", &self.session.non_interactive),
            ("acp_host.run-code", &self.acp_host.run_code),
            ("acp_host.plan-read", &self.acp_host.plan_read),
            ("acp_host.mcp", &self.acp_host.mcp),
            ("acp_host.plan-interaction", &self.acp_host.plan_interaction),
        ];
        let alternatives = [
            (
                "backend",
                &[
                    ("backend.native", &self.backend.native),
                    ("backend.acp", &self.backend.acp),
                ][..],
            ),
            (
                "capability.delegation",
                &[
                    (
                        "capability.delegation.native",
                        &self.capability.delegation.native,
                    ),
                    ("capability.delegation.acp", &self.capability.delegation.acp),
                ],
            ),
            (
                "protocol",
                &[
                    ("protocol.responses", &self.protocol.responses),
                    ("protocol.chat-completions", &self.protocol.chat_completions),
                    ("protocol.gemini", &self.protocol.gemini),
                ],
            ),
            (
                "role",
                &[
                    ("role.root:main", &self.role.root_main),
                    ("role.root:feishu", &self.role.root_feishu),
                    ("role.executor", &self.role.executor),
                    ("role.explorer", &self.role.explorer),
                    ("role.reviewer", &self.role.reviewer),
                    ("role.worktree_executor", &self.role.worktree_executor),
                ],
            ),
            (
                "delegation",
                &[
                    ("delegation.fast", &self.delegation.fast),
                    ("delegation.balanced", &self.delegation.balanced),
                    ("delegation.economy", &self.delegation.economy),
                ],
            ),
            (
                "standalone",
                &[
                    ("standalone.compaction", &self.standalone.compaction),
                    (
                        "standalone.permission-review",
                        &self.standalone.permission_review,
                    ),
                ],
            ),
        ];
        let mut references = BTreeMap::new();
        let slots = base
            .into_iter()
            .map(|(slot, names)| (slot, slot, names))
            .chain(alternatives.into_iter().flat_map(|(family, slots)| {
                slots
                    .iter()
                    .map(move |&(slot, names)| (family, slot, names))
            }));
        for (family, slot, names) in slots {
            if names.is_empty() {
                return Err(format!("slot {slot} must not be empty"));
            }
            let mut seen = BTreeSet::new();
            for name in names.iter().map(String::as_str) {
                if !seen.insert(name) {
                    return Err(format!("slot {slot} repeats document {name:?}"));
                }
                let (previous_family, previous_slot) =
                    *references.entry(name).or_insert((family, slot));
                if previous_family != family {
                    return Err(format!(
                        "document {name:?} conflicts between slots {previous_slot} and {slot}"
                    ));
                }
            }
        }
        let mut skills = BTreeSet::new();
        for hint in &self.skill_guidance {
            pl_tool::skill::validate_skill_name(&hint.name).map_err(|error| error.to_string())?;
            if !skills.insert(hint.name.to_ascii_lowercase()) {
                return Err(format!("duplicate skill guidance for {}", hint.name));
            }
            if references
                .insert(hint.document.as_str(), ("skill_guidance", "skill_guidance"))
                .is_some()
            {
                return Err(format!("duplicate guidance document {}", hint.document));
            }
        }
        Ok(references.into_keys().collect())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct BaseSlots {
    required: Vec<String>,
    default: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackendSlots {
    native: Vec<String>,
    acp: Vec<String>,
}

impl BackendSlots {
    fn for_backend(&self, backend: BackendKind) -> &[String] {
        match backend {
            BackendKind::Native => &self.native,
            BackendKind::Acp => &self.acp,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct ProtocolSlots {
    responses: Vec<String>,
    chat_completions: Vec<String>,
    gemini: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilitySlots {
    delegation: BackendSlots,
    skills: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleSlots {
    #[serde(rename = "root:main")]
    root_main: Vec<String>,
    #[serde(rename = "root:feishu")]
    root_feishu: Vec<String>,
    executor: Vec<String>,
    explorer: Vec<String>,
    reviewer: Vec<String>,
    worktree_executor: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillHint {
    name: String,
    document: String,
    scope: HintScope,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum HintScope {
    All,
    DefaultBase,
    Main,
    DelegatingMain,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct DelegationSlots {
    fast: Vec<String>,
    balanced: Vec<String>,
    economy: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModeSlots {
    #[serde(rename = "mode.auto")]
    auto: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct SessionSlots {
    non_interactive: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct AcpHostSlots {
    run_code: Vec<String>,
    plan_read: Vec<String>,
    mcp: Vec<String>,
    plan_interaction: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct StandaloneSlots {
    compaction: Vec<String>,
    permission_review: Vec<String>,
}
