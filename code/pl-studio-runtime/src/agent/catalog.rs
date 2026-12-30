//! Built-in declarations shared by root Agent selection and the child Profile view.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::instruction::{BuiltinRoleKey, InstructionCatalog};
use crate::{AgentWorkspaceMode, PureError};
use serde::Serialize;

use super::definition::{
    AgentDefinitionIdentity, AgentDefinitionOrigin, AgentDefinitionScope, AgentRootEntry,
    AgentUsageBinding,
};

/// Typed built-in child Agent ids.
///
/// Child ids are Rust declarations rather than document bodies, so static ID membership checks
/// never need an instruction catalog instance.
pub const BUILTIN_CHILD_IDS: &[&str] = &["executor", "explorer", "reviewer", "worktree_executor"];

const DECLARATIONS: [Declaration; 6] = [
    Declaration {
        id: "executor",
        scope: DeclarationScope::Child,
        entry: None,
        role: BuiltinRoleKey::Executor,
        display_name: "执行者",
        description: "实施明确的工程任务，并按明确委派承担授权内的验证或集成操作。",
        when_to_use: "已有明确目标和范围，需要修改代码，或按授权承担生成、集成与验证时。",
        workspace_mode: Some(AgentWorkspaceMode::Directory),
    },
    Declaration {
        id: "explorer",
        scope: DeclarationScope::Child,
        entry: None,
        role: BuiltinRoleKey::Explorer,
        display_name: "探索者",
        description: "只读探索代码、文档和现场事实。",
        when_to_use: "需要快速定位边界、依赖、实现入口或验证事实时。",
        workspace_mode: Some(AgentWorkspaceMode::Unrestricted),
    },
    Declaration {
        id: "reviewer",
        scope: DeclarationScope::Child,
        entry: None,
        role: BuiltinRoleKey::Reviewer,
        display_name: "审查者",
        description: "独立审查指定范围，并按委派执行必要验证或隔离验收。",
        when_to_use: "需要独立复核实现、证据或承担整体代码审查与必要验收时。",
        workspace_mode: Some(AgentWorkspaceMode::Review),
    },
    Declaration {
        id: "root:feishu",
        scope: DeclarationScope::Root,
        entry: Some(AgentRootEntry::Bot),
        role: BuiltinRoleKey::RootFeishu,
        display_name: "飞书主智能体",
        description: "通过已验证飞书入口处理用户请求并在原会话回复。",
        when_to_use: "可信飞书机器人归属的根会话。",
        workspace_mode: None,
    },
    Declaration {
        id: "root:main",
        scope: DeclarationScope::Root,
        entry: Some(AgentRootEntry::Studio),
        role: BuiltinRoleKey::RootMain,
        display_name: "主智能体",
        description: "接收用户请求并对整体任务负责。",
        when_to_use: "普通 Studio 会话的用户入口。",
        workspace_mode: None,
    },
    Declaration {
        id: "worktree_executor",
        scope: DeclarationScope::Child,
        entry: None,
        role: BuiltinRoleKey::WorktreeExecutor,
        display_name: "Worktree 执行者",
        description: "在独立 Git worktree 中实施明确委派的工作。",
        when_to_use: "需要物理隔离实施，或按授权执行工作树内指定的集成与验证操作时。",
        workspace_mode: Some(AgentWorkspaceMode::Worktree),
    },
];

/// Shared automatic dispatch and ACP instruction rendering use the same trusted declaration.
pub(crate) fn acp_child_role(id: &str) -> Option<(BuiltinRoleKey, AgentWorkspaceMode)> {
    let role = DECLARATIONS
        .iter()
        .find(|declaration| declaration.id == id)?;
    match role.role {
        BuiltinRoleKey::Explorer | BuiltinRoleKey::Executor | BuiltinRoleKey::WorktreeExecutor => {
            Some((role.role, role.workspace_mode?))
        }
        _ => None,
    }
}

/// Typed built-in catalog failure; startup must not treat this as damaged user data.
#[derive(Debug, Clone, thiserror::Error)]
#[error("invalid built-in Agent declarations: {message}")]
pub struct AgentCatalogError {
    message: String,
}

impl AgentCatalogError {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// An immutable product declaration. Usage scope is independent of its builtin origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinAgentDefinition {
    pub identity: AgentDefinitionIdentity,
    pub display_name: String,
    pub description: String,
    pub when_to_use: String,
    pub instructions: String,
    pub workspace_mode: Option<AgentWorkspaceMode>,
}

#[derive(Debug, Clone, Copy)]
struct Declaration {
    id: &'static str,
    scope: DeclarationScope,
    entry: Option<AgentRootEntry>,
    role: BuiltinRoleKey,
    display_name: &'static str,
    description: &'static str,
    when_to_use: &'static str,
    workspace_mode: Option<AgentWorkspaceMode>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum DeclarationScope {
    Root,
    Child,
}

/// One validated built-in declaration set owned by the process that prepared the instruction
/// resources.
///
/// Every role body comes from the loaded instruction catalog; there is no compiled-in prompt
/// text and no process-wide cache, so two processes with different installed resources can never
/// observe each other's declarations.
#[derive(Debug, Clone)]
pub struct BuiltinAgentCatalog {
    instructions: Arc<InstructionCatalog>,
    definitions: Vec<BuiltinAgentDefinition>,
}

impl BuiltinAgentCatalog {
    /// Builds the complete immutable catalog, or its error, from one loaded instruction catalog.
    pub fn from_instructions(
        instructions: Arc<InstructionCatalog>,
    ) -> std::result::Result<Self, AgentCatalogError> {
        let definitions = load(&instructions)
            .map_err(|error| AgentCatalogError::invalid(format!("{error:#}")))?;
        Ok(Self {
            instructions,
            definitions,
        })
    }

    /// Validates the complete built-in catalog before configuration recovery or publication starts.
    pub fn validate_startup_entries(&self) -> std::result::Result<(), AgentCatalogError> {
        if self.definitions.is_empty() {
            return Err(AgentCatalogError::invalid(
                "built-in Agent declaration catalog is empty",
            ));
        }
        for entry in [AgentRootEntry::Studio, AgentRootEntry::Bot] {
            let count = self
                .definitions
                .iter()
                .filter(|definition| {
                    definition.identity.usage_binding == AgentUsageBinding::RootEntry(entry)
                })
                .count();
            if count != 1 {
                return Err(AgentCatalogError::invalid(format!(
                    "trusted product entry `{entry:?}` has {count} root declarations; expected exactly one"
                )));
            }
        }
        Ok(())
    }

    pub fn definitions(&self) -> &[BuiltinAgentDefinition] {
        &self.definitions
    }

    pub fn definition(&self, id: &str) -> Option<&BuiltinAgentDefinition> {
        self.definitions
            .iter()
            .find(|definition| definition.identity.id == id)
    }

    pub fn root_definition(
        &self,
        entry: AgentRootEntry,
    ) -> std::result::Result<&BuiltinAgentDefinition, PureError> {
        self.definitions
            .iter()
            .find(|definition| {
                definition.identity.usage_binding == AgentUsageBinding::RootEntry(entry)
            })
            .ok_or_else(|| {
                PureError::ConfigError(format!(
                    "trusted product entry `{entry:?}` has no built-in root Agent declaration"
                ))
            })
    }

    pub fn child_ids(&self) -> BTreeSet<&str> {
        self.definitions
            .iter()
            .filter(|definition| definition.identity.scope == AgentDefinitionScope::Child)
            .map(|definition| definition.identity.id.as_str())
            .collect()
    }

    pub fn is_child_id(&self, id: &str) -> bool {
        self.definitions.iter().any(|definition| {
            definition.identity.scope == AgentDefinitionScope::Child && definition.identity.id == id
        })
    }

    /// The instruction catalog this declaration set was built from.
    pub fn instructions(&self) -> &Arc<InstructionCatalog> {
        &self.instructions
    }
}

fn load(instructions: &InstructionCatalog) -> anyhow::Result<Vec<BuiltinAgentDefinition>> {
    let mut definitions = Vec::with_capacity(DECLARATIONS.len());
    let mut ids = BTreeSet::new();
    for declaration in &DECLARATIONS {
        validate_declaration(declaration)?;
        if !ids.insert(declaration.id) {
            anyhow::bail!("duplicate built-in Agent id `{}`", declaration.id);
        }
        let body = instructions.role_body(declaration.role);
        let body = body.trim();
        anyhow::ensure!(
            !body.is_empty(),
            "Agent declaration `{}` has empty instructions",
            declaration.id
        );
        let usage_binding = match (declaration.scope, declaration.entry) {
            (DeclarationScope::Root, Some(entry)) => AgentUsageBinding::RootEntry(entry),
            (DeclarationScope::Child, None) => AgentUsageBinding::Child,
            _ => anyhow::bail!("invalid usage binding for Agent `{}`", declaration.id),
        };
        let revision = content_revision(declaration, body, &usage_binding)?;
        let identity = AgentDefinitionIdentity {
            id: declaration.id.to_owned(),
            scope: declaration.scope.into(),
            usage_binding,
            revision,
            origin: AgentDefinitionOrigin::Builtin,
        };
        definitions.push(BuiltinAgentDefinition {
            identity,
            display_name: declaration.display_name.to_owned(),
            description: declaration.description.to_owned(),
            when_to_use: declaration.when_to_use.to_owned(),
            instructions: body.to_owned(),
            workspace_mode: declaration.workspace_mode,
        });
    }
    if definitions.is_empty() {
        anyhow::bail!("built-in Agent declaration catalog is empty");
    }
    for entry in [AgentRootEntry::Studio, AgentRootEntry::Bot] {
        let count = DECLARATIONS
            .iter()
            .filter(|declaration| {
                declaration.scope == DeclarationScope::Root && declaration.entry == Some(entry)
            })
            .count();
        anyhow::ensure!(
            count == 1,
            "trusted product entry `{entry:?}` has {count} root declarations; expected exactly one"
        );
    }
    definitions.sort_by(|left, right| left.identity.id.cmp(&right.identity.id));
    Ok(definitions)
}

fn validate_declaration(declaration: &Declaration) -> anyhow::Result<()> {
    let id_valid = match declaration.scope {
        DeclarationScope::Root => declaration
            .id
            .strip_prefix("root:")
            .is_some_and(valid_agent_id),
        DeclarationScope::Child => {
            declaration.id != crate::config::ROOT_AGENT_ROUTE_KEY && valid_agent_id(declaration.id)
        }
    };
    if !id_valid {
        anyhow::bail!(
            "Agent declaration `{}` has an invalid id for its scope",
            declaration.id
        );
    }
    match (declaration.scope, declaration.entry) {
        (DeclarationScope::Root, Some(_)) | (DeclarationScope::Child, None) => {}
        (DeclarationScope::Root, None) => {
            anyhow::bail!(
                "root Agent declaration `{}` must bind one trusted product entry",
                declaration.id
            )
        }
        (DeclarationScope::Child, Some(_)) => {
            anyhow::bail!(
                "child Agent declaration `{}` cannot bind a root product entry",
                declaration.id
            )
        }
    }
    for (field, value) in [
        ("display_name", declaration.display_name),
        ("description", declaration.description),
        ("when_to_use", declaration.when_to_use),
    ] {
        if value.trim().is_empty() {
            anyhow::bail!("Agent declaration `{}` has empty {field}", declaration.id);
        }
    }
    anyhow::ensure!(
        declaration.scope != DeclarationScope::Root || declaration.workspace_mode.is_none(),
        "root Agent declaration `{}` cannot define a child workspace mode",
        declaration.id
    );
    anyhow::ensure!(
        declaration.scope != DeclarationScope::Child || declaration.workspace_mode.is_some(),
        "child Agent declaration `{}` must define a workspace mode",
        declaration.id
    );
    Ok(())
}

fn valid_agent_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

/// Deterministic identity revision over the typed declaration plus the actual role body.
///
/// It never depends on a directory path, a file timestamp or a load order.
fn content_revision(
    declaration: &Declaration,
    instructions: &str,
    usage_binding: &AgentUsageBinding,
) -> anyhow::Result<String> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Revision<'a> {
        id: &'a str,
        scope: DeclarationScope,
        usage_binding: &'a AgentUsageBinding,
        display_name: &'a str,
        description: &'a str,
        when_to_use: &'a str,
        instructions: &'a str,
        workspace_mode: Option<AgentWorkspaceMode>,
    }
    let revision = Revision {
        id: declaration.id,
        scope: declaration.scope,
        usage_binding,
        display_name: declaration.display_name,
        description: declaration.description,
        when_to_use: declaration.when_to_use,
        instructions,
        workspace_mode: declaration.workspace_mode,
    };
    Ok(any_agent::context::content_hash(&serde_json::to_vec(
        &revision,
    )?))
}

impl From<DeclarationScope> for AgentDefinitionScope {
    fn from(scope: DeclarationScope) -> Self {
        match scope {
            DeclarationScope::Root => Self::Root,
            DeclarationScope::Child => Self::Child,
        }
    }
}
