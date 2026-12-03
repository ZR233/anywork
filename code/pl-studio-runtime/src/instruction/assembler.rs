use crate::Result;
use pl_model::{model::ModelDefinition, protocol::WireApi};

use crate::config::InstructionsConfig;
use pl_tool::workspace::WorkspaceInstructions;
use pl_tool::workspace::load_workspace_instruction_documents;

use super::{
    AgentInstructionShape, InstructionAssemblyRequest, InstructionBlock, InstructionSnapshot,
    InstructionSource, InstructionSourceKind,
};

const DEFAULT_BASE_INSTRUCTIONS: &str = include_str!("../prompts/system.md");
const OUTPUT_CHANNEL_PLACEHOLDER: &str = "{{OUTPUT_CHANNEL_RULE}}";
const NATIVE_PHASES_CHANNEL_RULE: &str = "输出通道：在发起 `run_code`、`task` 等工具调用的同一轮回复中，直接以正常可见文本输出过程说明（支持原生 `phase` 的模型分别使用 `commentary` 与 `final_answer` 通道），不要输出字面 `<commentary>` 或 `<final>` 标签，也不要把过程说明作为无工具调用的独立结束回复发出；隐藏推理留在内部。";
const TAGGED_TEXT_CHANNEL_RULE: &str = "输出通道：在发起工具调用的同轮或过程阶段使用 `<commentary>...</commentary>` 包裹过程说明，仅在全部完成准备收尾时使用 `<final>...</final>` 包裹最终答复；隐藏推理留在内部。";
pub(super) const DELEGATION_START_MARKER: &str = "\n## 子代理协作（跨角色合同）";
const DELEGATION_END_MARKER: &str = "\n## 增量验证建议";
pub struct InstructionAssembler;

impl InstructionAssembler {
    /// Captures the complete instruction sources for one Thread.
    ///
    /// The Agent definition and the optional Mode profile are the only role inputs; they are
    /// recorded as separate sources so later Mode updates cannot rewrite identity.
    pub fn assemble(request: InstructionAssemblyRequest<'_>) -> Result<InstructionSnapshot> {
        let config_instructions = request.instructions;
        let agent = request.agent;
        let base = base_block(
            config_instructions,
            request.model,
            request.delegation_available,
        );
        let mut snapshot = InstructionSnapshot {
            agent: agent.identity().clone(),
            agent_shape: AgentInstructionShape::Absent,
            base,
            developer: Vec::new(),
            user: Vec::new(),
        };

        let has_project_comm = request
            .skill_catalog
            .and_then(|catalog| catalog.find("project-communication"))
            .is_some();
        let has_subagent_workflow = request
            .skill_catalog
            .and_then(|catalog| catalog.find("subagent-workflow"))
            .is_some();
        let agent_instructions = match agent.identity().origin {
            crate::agent::definition::AgentDefinitionOrigin::Builtin => trim_agent_skill_guidance(
                agent.instructions(),
                has_project_comm,
                has_subagent_workflow,
                request.delegation_available,
            ),
            _ => agent.instructions().to_owned(),
        };
        snapshot.push_developer(
            InstructionSource::new(InstructionSourceKind::AgentDefinition, agent.label()),
            &agent_instructions,
        );
        snapshot.agent_shape = AgentInstructionShape::from_agent_blocks(&snapshot.developer)?;
        if let Some(mode) = request.mode {
            snapshot.push_developer(
                InstructionSource::new(InstructionSourceKind::ModeDefinition, mode.label),
                mode.instructions,
            );
        }
        if let Some(preference) = request.delegation_preference {
            snapshot.push_developer(
                InstructionSource::new(
                    InstructionSourceKind::DelegationPreference,
                    "delegation preference",
                ),
                preference,
            );
        }
        if request.non_interactive {
            snapshot.push_developer(
                InstructionSource::new(InstructionSourceKind::SessionInteractivity, "interactivity"),
                "Session interactivity: non-interactive CLI (`anywk exec`). Execute clear, authorized tasks directly. Request input only for a blocking decision.",
            );
        }
        if let Some(config) = config_instructions {
            snapshot.push_developer(
                InstructionSource::new(InstructionSourceKind::ConfigDeveloper, "config developer"),
                &config.developer,
            );
        }
        if request.skills.is_some_and(|skills| skills.enabled) {
            snapshot.push_developer(
                InstructionSource::new(InstructionSourceKind::Skills, "skills"),
                pl_tool::skill::SKILLS_USAGE_INSTRUCTION,
            );
        }

        if let Some(config) = config_instructions {
            snapshot.push_user(
                InstructionSource::new(InstructionSourceKind::ConfigUser, "config user"),
                &config.user,
            );
            add_project_documents(
                &mut snapshot,
                request.workspace_root,
                request.current_dir,
                config,
                request.workspace_documents,
            )?;
        }

        Ok(snapshot)
    }
}

fn base_block(
    config: Option<&InstructionsConfig>,
    model: &ModelDefinition,
    delegation_available: bool,
) -> InstructionBlock {
    if let Some(base_override) = config
        .map(|config| config.base_override.trim())
        .filter(|content| !content.is_empty())
    {
        return InstructionBlock {
            source: InstructionSource::new(
                InstructionSourceKind::ConfigBaseOverride,
                "config base override",
            ),
            content: base_override.to_string(),
        };
    }
    model_base_block(
        &model.base.model_messages.instructions_template,
        model.extra.binding.transport.protocol,
        delegation_available,
    )
}

pub(super) fn model_base_block(
    instructions: &str,
    wire_api: WireApi,
    delegation_available: bool,
) -> InstructionBlock {
    if !instructions.trim().is_empty() {
        return InstructionBlock {
            source: InstructionSource::new(InstructionSourceKind::ModelBase, "model base"),
            content: instructions.trim().to_string(),
        };
    }
    InstructionBlock {
        source: InstructionSource::new(InstructionSourceKind::BuiltInBase, "built-in base"),
        content: render_builtin_base(wire_api, delegation_available),
    }
}

fn render_builtin_base(wire_api: WireApi, delegation_available: bool) -> String {
    let channel_rule = match wire_api {
        WireApi::Responses => NATIVE_PHASES_CHANNEL_RULE,
        WireApi::ChatCompletions | WireApi::GeminiGenerateContent => TAGGED_TEXT_CHANNEL_RULE,
    };
    let rendered = DEFAULT_BASE_INSTRUCTIONS
        .trim()
        .replace(OUTPUT_CHANNEL_PLACEHOLDER, channel_rule);
    if delegation_available {
        rendered
    } else {
        trim_base_delegation_contract(&rendered)
    }
}

fn trim_agent_skill_guidance(
    instructions: &str,
    has_project_comm: bool,
    has_subagent_workflow: bool,
    delegation_available: bool,
) -> String {
    instructions
        .split("\n\n")
        .filter(|para| {
            let trimmed = para.trim();
            if trimmed.is_empty() {
                return false;
            }
            if !has_project_comm && trimmed.contains("`project-communication`") {
                return false;
            }
            if (!delegation_available || !has_subagent_workflow)
                && trimmed.contains("`subagent-workflow`")
            {
                return false;
            }
            true
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn trim_base_delegation_contract(base: &str) -> String {
    let Some(start) = base.find(DELEGATION_START_MARKER) else {
        return base.to_string();
    };
    let Some(rel_end) = base[start..].find(DELEGATION_END_MARKER) else {
        return base.to_string();
    };
    let end = start + rel_end;
    format!("{}{}", &base[..start], &base[end..])
}

fn add_project_documents(
    snapshot: &mut InstructionSnapshot,
    workspace_root: &std::path::Path,
    current_dir: &std::path::Path,
    config: &InstructionsConfig,
    loaded_documents: Option<&WorkspaceInstructions>,
) -> Result<()> {
    let documents = match loaded_documents {
        Some(documents) => documents.clone(),
        None => load_workspace_instruction_documents(
            workspace_root,
            current_dir,
            config.project_doc_max_bytes,
            &config.project_doc_fallback_filenames,
        )?,
    };
    for document in documents.documents {
        let label = document
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "project document".to_string());
        snapshot.push_user(
            InstructionSource::path(InstructionSourceKind::ProjectDoc, label, &document.path),
            &document.content,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::definition::{AgentRootEntry, ResolvedAgentDefinition};
    use pl_model::model::ModelDefinition;
    use pl_tool::skill::{
        SkillCatalog, SkillInvocationPolicy, SkillMetadata, SkillProviderId, SkillResourceBase,
        SkillSourceKind, SkillsConfig,
    };

    #[test]
    fn assembler_trims_unavailable_skills_delegation_and_marks_non_interactive_cli() {
        let model = ModelDefinition::compatible("gpt-6-luna");
        let agent = ResolvedAgentDefinition::root(AgentRootEntry::Studio).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let snapshot = InstructionAssembler::assemble(InstructionAssemblyRequest {
            instructions: None,
            skills: None,
            skill_catalog: None,
            agent: &agent,
            mode: None,
            model: &model,
            workspace_root: dir.path(),
            current_dir: dir.path(),
            workspace_documents: None,
            delegation_preference: None,
            non_interactive: true,
            delegation_available: false,
        })
        .unwrap();
        assert!(
            !snapshot
                .base
                .content
                .contains("## 子代理协作（跨角色合同）")
        );
        assert!(snapshot.base.content.contains("## 增量验证建议"));
        assert!(snapshot.base.content.contains("## 工作过程与沟通"));
        assert!(!snapshot.base.content.contains(OUTPUT_CHANNEL_PLACEHOLDER));
        let text = snapshot.trusted_text();
        assert!(!text.contains("`project-communication`"));
        assert!(!text.contains("`subagent-workflow`"));
        assert!(text.contains("non-interactive CLI (`anywk exec`)"));
        assert!(
            !snapshot
                .developer
                .iter()
                .any(|block| block.source.kind == InstructionSourceKind::Platform)
        );
    }

    #[test]
    fn resident_skill_instruction_is_independent_of_catalog_contents() {
        let model = ModelDefinition::compatible("gpt-6-luna");
        let agent = ResolvedAgentDefinition::root(AgentRootEntry::Studio).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let assemble = |catalog: &SkillCatalog| {
            InstructionAssembler::assemble(InstructionAssemblyRequest {
                instructions: None,
                skills: Some(&SkillsConfig::default()),
                skill_catalog: Some(catalog),
                agent: &agent,
                mode: None,
                model: &model,
                workspace_root: dir.path(),
                current_dir: dir.path(),
                workspace_documents: None,
                delegation_preference: None,
                non_interactive: false,
                delegation_available: true,
            })
            .unwrap()
        };
        let empty = SkillCatalog {
            project_dir: dir.path().join(".agents/skills"),
            skills: Vec::new(),
            warnings: Vec::new(),
            complete: true,
        };
        let with_unrelated_skill = SkillCatalog {
            skills: vec![SkillMetadata {
                name: "unrelated-added-skill".into(),
                description: "a description that must remain per-task only".into(),
                category: None,
                platforms: Vec::new(),
                source: SkillSourceKind::Project,
                path: dir.path().join("unrelated-added-skill/SKILL.md"),
                provider_id: SkillProviderId::new("fixture").unwrap(),
                invocation: SkillInvocationPolicy::default(),
                resource_base: SkillResourceBase::Directory {
                    path: dir.path().join("unrelated-added-skill"),
                },
            }],
            ..empty.clone()
        };

        let first = assemble(&empty);
        let second = assemble(&with_unrelated_skill);
        assert_eq!(first.trusted_text(), second.trusted_text());
        let skill_block = first
            .developer
            .iter()
            .find(|block| block.source.kind == InstructionSourceKind::Skills)
            .unwrap();
        assert_eq!(
            skill_block.content,
            pl_tool::skill::SKILLS_USAGE_INSTRUCTION
        );
        assert!(!first.trusted_text().contains("unrelated-added-skill"));
        assert!(
            pl_tool::skill::build_skill_suggestions_from_catalog(
                &with_unrelated_skill,
                "unrelated-added-skill",
                &[],
            )
            .is_some()
        );
    }

    #[test]
    fn builtin_base_renders_channel_rule_per_wire_api_and_preserves_trim_on_rebind() {
        let mut responses_model = ModelDefinition::compatible("gpt-6-luna");
        responses_model.extra.binding.transport =
            pl_model::model::ModelTransportProfile::responses_http();
        let agent = ResolvedAgentDefinition::root(AgentRootEntry::Studio).unwrap();
        let dir = tempfile::tempdir().unwrap();

        let mut snapshot = InstructionAssembler::assemble(InstructionAssemblyRequest {
            instructions: None,
            skills: None,
            skill_catalog: None,
            agent: &agent,
            mode: None,
            model: &responses_model,
            workspace_root: dir.path(),
            current_dir: dir.path(),
            workspace_documents: None,
            delegation_preference: None,
            non_interactive: false,
            delegation_available: false,
        })
        .unwrap();

        assert!(!snapshot.base.content.contains(OUTPUT_CHANNEL_PLACEHOLDER));
        assert!(
            snapshot
                .base
                .content
                .contains("不要输出字面 `<commentary>` 或 `<final>` 标签")
        );
        assert!(
            !snapshot
                .base
                .content
                .contains("使用 `<commentary>...</commentary>` 包裹过程说明")
        );
        assert!(
            !snapshot
                .base
                .content
                .contains("## 子代理协作（跨角色合同）")
        );

        assert!(snapshot.rebind_model_base("", WireApi::ChatCompletions));
        assert!(
            snapshot
                .base
                .content
                .contains("使用 `<commentary>...</commentary>` 包裹过程说明")
        );
        assert!(
            !snapshot
                .base
                .content
                .contains("不要输出字面 `<commentary>` 或 `<final>` 标签")
        );
        assert!(
            !snapshot
                .base
                .content
                .contains("## 子代理协作（跨角色合同）")
        );

        assert!(!snapshot.rebind_model_base("", WireApi::GeminiGenerateContent));
        assert!(snapshot.rebind_model_base("", WireApi::Responses));
        assert!(
            snapshot
                .base
                .content
                .contains("不要输出字面 `<commentary>` 或 `<final>` 标签")
        );
    }
}
