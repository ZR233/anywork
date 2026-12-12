use std::path::Path;

use pl_model::model::ModelDefinition;
use pl_model::protocol::WireApi;
use serde::{Deserialize, Serialize};

use crate::agent::definition::{AgentDefinitionIdentity, ResolvedAgentDefinition};
use crate::config::InstructionsConfig;
use pl_tool::workspace::WorkspaceInstructions;

use super::{BackendKind, InstructionCatalog};

/// 当前 instruction snapshot 的载荷格式与版本。
pub(crate) const SNAPSHOT_FORMAT: &str = "pl.studio.instructions";
pub(crate) const SNAPSHOT_VERSION: u32 = 5;

/// 统一指令装配的输入。
///
/// Agent 定义与 Mode 指令是两个独立来源：前者表达谁在执行，后者表达本轮如何执行。装配只
/// 读取已解析定义与已冻结 Mode，不重新选择角色、不扫描 Profile 目录。
#[derive(Debug, Clone)]
pub struct InstructionAssemblyRequest<'a> {
    pub catalog: &'a InstructionCatalog,
    pub instructions: Option<&'a InstructionsConfig>,
    /// 已解析的 Agent 定义；普通 root、飞书 root 与 child 都必须提供。
    pub agent: &'a ResolvedAgentDefinition,
    /// 当前根会话 Mode 的执行方式指令；child 没有。
    pub mode: Option<ModeInstructionProfile<'a>>,
    pub model: &'a ModelDefinition,
    pub workspace_root: &'a Path,
    pub current_dir: &'a Path,
    /// 已由宿主读取的项目说明文档。
    ///
    /// 远程工作区的路径只存在于远程主机，不能再次交给本地文件系统读取；
    /// 宿主若已完成读取，应通过此字段传入 canonical 文档集合。
    pub workspace_documents: Option<&'a WorkspaceInstructions>,
    pub delegation_preference: Option<&'a str>,
    pub capabilities: super::InstructionCapabilities,
}

/// 产品层为一次 Turn 提供的 Mode 执行方式指令。
#[derive(Debug, Clone, Copy)]
pub struct ModeInstructionProfile<'a> {
    pub label: &'a str,
    pub instructions: &'a str,
}

/// 冻结的完整指令来源。
///
/// `agent` 只保存身份、范围与修订；角色正文保存在 `developer` 的 Agent 来源块中，因此不会
/// 出现第二份可变角色提示词。Mode 来源块由 Mode 更新独占。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstructionSnapshot {
    pub agent: AgentDefinitionIdentity,
    /// Frozen presence and content identity of the unique Agent-owned instruction block.
    pub agent_shape: AgentInstructionShape,
    pub base: InstructionBlock,
    pub base_meta: InstructionBaseMetadata,
    #[serde(default)]
    pub developer: Vec<InstructionBlock>,
    #[serde(default)]
    pub user: Vec<InstructionBlock>,
}

/// Frozen overrides and facts from the most recent rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstructionBaseMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_override: Option<ExplicitBaseOverride>,
    pub delegation_available: bool,
    #[serde(default)]
    /// Older schemas baked the role guidance into the immutable Agent block.
    pub legacy_role_guidance: bool,
    pub backend: BackendKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<WireApi>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_revision: Option<String>,
}

/// The origin and original body of a user-supplied base override.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "body", rename_all = "camelCase")]
pub enum ExplicitBaseOverride {
    Config(String),
    LegacyProfile(String),
}

impl ExplicitBaseOverride {
    pub fn body(&self) -> &str {
        match self {
            Self::Config(body) | Self::LegacyProfile(body) => body,
        }
    }
}

/// Agent block shape is frozen independently of its body, which remains owned only by `developer`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentInstructionShape {
    Absent,
    Present {
        #[serde(rename = "contentHash")]
        content_hash: String,
    },
}

impl AgentInstructionShape {
    pub(crate) fn from_agent_blocks(
        developer: &[InstructionBlock],
    ) -> Result<Self, crate::PureError> {
        let mut blocks = developer
            .iter()
            .filter(|block| block.source.kind == InstructionSourceKind::AgentDefinition);
        let Some(block) = blocks.next() else {
            return Ok(Self::Absent);
        };
        if blocks.next().is_some() {
            return Err(crate::PureError::ConfigError(
                "instruction snapshot has multiple Agent sources".into(),
            ));
        }
        Ok(Self::Present {
            content_hash: any_agent::context::content_hash(block.content.as_bytes()),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstructionBlock {
    pub source: InstructionSource,
    pub content: String,
}

/// Effective instruction material recovered from the current generic context records.
pub(crate) struct CurrentInstructionContext<'a> {
    body: std::borrow::Cow<'a, str>,
    canonical: bool,
    latest_snapshot: Option<&'a any_agent::context::ContextRecord>,
}

impl CurrentInstructionContext<'_> {
    pub(crate) fn body(&self) -> &str {
        &self.body
    }

    pub(crate) fn latest_snapshot(&self) -> Option<&any_agent::context::ContextRecord> {
        self.latest_snapshot
    }

    /// Matches the current authority only when both its effective bytes and record shape are
    /// canonical. A joined legacy body is not canonical merely because its text happens to match.
    pub(crate) fn is_canonical_for(&self, expected: &str) -> bool {
        self.canonical && self.body == expected
    }
}

/// Keep the same ordering rules for Mode changes and pre-inference repairs.
pub(crate) fn with_instruction_snapshot(
    records: &any_agent::context::ContextRecords,
    snapshot: any_agent::context::ContextRecord,
    append: bool,
) -> any_agent::context::ContextRecords {
    use any_agent::context::ContextSource;
    if append {
        let mut next = records.clone();
        next.push(snapshot);
        return next;
    }
    let mut next = records.filtered(|record| {
        !matches!(
            record.source,
            ContextSource::Instruction | ContextSource::InstructionSnapshot { .. }
        )
    });
    next.insert(0, snapshot);
    next
}

/// Projects the current instruction authority from generic context without interpreting its
/// producer payload. This shared comparison keeps restoration and Mode no-op decisions aligned.
pub(crate) fn current_instruction_context(
    records: &any_agent::context::ContextRecords,
) -> CurrentInstructionContext<'_> {
    use any_agent::context::{ContextContent, ContextSource};

    let latest_snapshot = records
        .iter()
        .rev()
        .find(|record| matches!(record.source, ContextSource::InstructionSnapshot { .. }));
    let current_records = if let Some(latest) = latest_snapshot {
        vec![latest]
    } else {
        records
            .iter()
            .filter(|record| record.source == ContextSource::Instruction)
            .collect::<Vec<_>>()
    };
    if let [record] = current_records.as_slice()
        && let [ContextContent::Text { text }] = record.content.as_slice()
    {
        let valid_hash = match &record.source {
            ContextSource::InstructionSnapshot { content_hash, .. } => {
                *content_hash == any_agent::context::content_hash(text.as_bytes())
            }
            _ => true,
        };
        return CurrentInstructionContext {
            body: std::borrow::Cow::Borrowed(text.as_ref()),
            canonical: record.turn_id.is_none() && record.tool_calls.is_empty() && valid_hash,
            latest_snapshot,
        };
    }
    // Legacy or malformed multi-part instructions still participate in replacement lineage.
    let body = current_records
        .iter()
        .flat_map(|record| &record.content)
        .filter_map(|content| match content {
            ContextContent::Text { text } => Some(text.as_ref()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    CurrentInstructionContext {
        body: std::borrow::Cow::Owned(body),
        canonical: false,
        latest_snapshot,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstructionSource {
    pub kind: InstructionSourceKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum InstructionSourceKind {
    BuiltInBase,
    ModelBase,
    ConfigBaseOverride,
    /// 只由历史快照迁移恢复的显式 base override 来源。
    ProfileBaseOverride,
    /// 由 Agent 定义提供的角色指令。
    AgentDefinition,
    /// 可选能力指引，不属于冻结的 Agent 正文。
    RoleGuidance,
    /// 由当前 Mode 提供的执行方式指令。
    ModeDefinition,
    DelegationPreference,
    Platform,
    SessionInteractivity,
    ConfigDeveloper,
    /// 历史快照中的 Profile 上下文档来源；当前没有生产者。
    ProfileDeveloper,
    Skills,
    ToolGroup,
    SubagentConstraint,
    SubagentForce,
    ConfigUser,
    /// 历史快照中的 Profile 上下文来源；当前没有生产者。
    ProfileUser,
    ProjectDoc,
    WorkspaceFallback,
    SkillInvocation,
    SkillSuggestions,
}

impl InstructionSnapshot {
    /// Renders the complete trusted instruction body with one canonical separator.
    ///
    /// Creation, Mode switching, request preparation and compaction recovery all use this
    /// single entry, so the persisted `InstructionSnapshot` record, its content hash and the
    /// model-visible prefix never diverge on block ordering or separators.
    pub(crate) fn trusted_text(&self) -> String {
        std::iter::once(&self.base)
            .chain(self.developer.iter())
            .map(format_block)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Content hash of the canonical trusted body rendered by [`Self::trusted_text`].
    pub(crate) fn trusted_content_hash(&self) -> String {
        any_agent::context::content_hash(self.trusted_text().as_bytes())
    }

    /// Rewrites the single Mode-owned instruction source of an already validated snapshot.
    ///
    /// The frozen Agent source is never touched here: Mode switching, Turn preparation and
    /// compaction own execution semantics, never identity. A missing or duplicated Mode source is
    /// a structural error instead of being silently created, removed or defaulted.
    pub(crate) fn set_mode_instruction(
        &mut self,
        label: &str,
        content: &str,
    ) -> Result<bool, crate::PureError> {
        if content.trim().is_empty() {
            return Err(crate::PureError::ConfigError(
                "Mode instructions must not be empty".into(),
            ));
        }
        let mut modes = self
            .developer
            .iter_mut()
            .filter(|block| block.source.kind == InstructionSourceKind::ModeDefinition);
        let block = modes.next().ok_or_else(|| {
            crate::PureError::ConfigError("saved instruction snapshot has no Mode source".into())
        })?;
        if modes.next().is_some() {
            return Err(crate::PureError::ConfigError(
                "saved instruction snapshot has more than one Mode source".into(),
            ));
        }
        let content = content.trim();
        let changed = block.content != content || block.source.label != label;
        block.content = content.to_owned();
        block.source.label = label.to_owned();
        Ok(changed)
    }

    /// Projects captured instruction sources without rescanning files or changing their content.
    pub(crate) fn context_records(
        &self,
        thread_id: &str,
    ) -> Vec<any_agent::context::ContextRecord> {
        use any_agent::context::{ContextContent, ContextRecord, ContextSource};
        use std::sync::Arc;
        let mut records = Vec::with_capacity(1 + self.user.len());
        records.push(ContextRecord {
            tool_data: Default::default(),
            id: format!("instruction:{thread_id}:0"),
            turn_id: None,
            source: ContextSource::Instruction,
            content: vec![ContextContent::Text {
                text: Arc::from(self.trusted_text()),
            }],
            tool_calls: Vec::new(),
        });
        for (offset, block) in self.user.iter().enumerate() {
            let source = if block.source.kind == InstructionSourceKind::ProjectDoc {
                "project"
            } else {
                "user"
            };
            let index = offset + 1;
            records.push(ContextRecord {
                tool_data: Default::default(),
                id: format!("instruction:{thread_id}:{index}"),
                turn_id: None,
                source: ContextSource::RuntimeFact {
                    source_id: format!("studio.instructions:{source}:{offset}"),
                },
                content: vec![ContextContent::Text {
                    text: Arc::from(format_block(block)),
                }],
                tool_calls: Vec::new(),
            });
        }
        records
    }

    pub(super) fn push_developer(&mut self, source: InstructionSource, content: &str) {
        push_non_empty(&mut self.developer, source, content);
    }

    pub(super) fn push_user(&mut self, source: InstructionSource, content: &str) {
        push_non_empty(&mut self.user, source, content);
    }
}

fn format_block(block: &InstructionBlock) -> String {
    if block.source.kind == InstructionSourceKind::ProjectDoc
        && let Some(path) = &block.source.path
    {
        return format!(
            "# Project instructions · domain=workspace · {path}\n{}",
            block.content
        );
    }
    match &block.source.path {
        Some(path) => format!("# {} ({path})\n{}", block.source.label, block.content),
        None => format!("# {}\n{}", block.source.label, block.content),
    }
}

impl InstructionSource {
    pub(super) fn new(kind: InstructionSourceKind, label: impl Into<String>) -> Self {
        Self {
            kind,
            label: label.into(),
            path: None,
        }
    }

    pub(super) fn path(kind: InstructionSourceKind, label: impl Into<String>, path: &Path) -> Self {
        Self {
            kind,
            label: label.into(),
            path: Some(path.display().to_string()),
        }
    }
}

fn push_non_empty(blocks: &mut Vec<InstructionBlock>, source: InstructionSource, content: &str) {
    let content = content.trim();
    if content.is_empty() {
        return;
    }
    blocks.push(InstructionBlock {
        source,
        content: content.to_string(),
    });
}
