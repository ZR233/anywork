use crate::Result;
use crate::config::InstructionsConfig;
use pl_model::protocol::WireApi;
use pl_tool::workspace::{WorkspaceInstructions, load_workspace_instruction_documents};

use super::{
    AgentInstructionShape, BackendKind, ExplicitBaseOverride, InstructionAssemblyRequest,
    InstructionBaseMetadata, InstructionBlock, InstructionCatalog, InstructionSnapshot,
    InstructionSource, InstructionSourceKind,
};

pub struct InstructionAssembler;

impl InstructionAssembler {
    /// Captures the complete instruction sources for one Native Thread.
    ///
    /// The canonical Agent definition, optional capability guidance, and Mode profile are
    /// independent sources so changes to guidance or Mode cannot rewrite identity.
    pub fn assemble(request: InstructionAssemblyRequest<'_>) -> Result<InstructionSnapshot> {
        let catalog = request.catalog;
        let config_instructions = request.instructions;
        let agent = request.agent;
        let wire_api = request.model.spec.binding.api();
        let explicit_override = config_instructions
            .map(|config| config.base_override.trim())
            .filter(|content| !content.is_empty())
            .map(|body| ExplicitBaseOverride::Config(body.to_owned()));
        let base = render_native_base(
            catalog,
            explicit_override.as_ref(),
            &request.model.spec.metadata.instructions,
            wire_api,
            request.capabilities.delegation_available,
        );
        let mut snapshot = InstructionSnapshot {
            agent: agent.identity().clone(),
            agent_shape: AgentInstructionShape::Absent,
            base,
            base_meta: InstructionBaseMetadata {
                explicit_override,
                legacy_role_guidance: false,
                delegation_available: request.capabilities.delegation_available,
                backend: BackendKind::Native,
                protocol: Some(wire_api),
                catalog_revision: Some(catalog.revision().to_owned()),
            },
            developer: Vec::new(),
            user: Vec::new(),
        };

        let agent_body = agent.instructions();
        if !agent_body.trim().is_empty() {
            snapshot.developer.push(InstructionBlock {
                source: InstructionSource::new(
                    InstructionSourceKind::AgentDefinition,
                    agent.label(),
                ),
                content: agent_body.to_owned(),
            });
        }
        snapshot.agent_shape = AgentInstructionShape::from_agent_blocks(&snapshot.developer)?;

        if let Some(mode) = request.mode {
            snapshot.push_developer(
                InstructionSource::new(InstructionSourceKind::ModeDefinition, mode.label),
                mode.instructions,
            );
        }
        if request.capabilities.non_interactive {
            snapshot.push_developer(
                InstructionSource::new(
                    InstructionSourceKind::SessionInteractivity,
                    "interactivity",
                ),
                &catalog.session_non_interactive(),
            );
        }
        snapshot.apply_capability_instructions(
            catalog,
            request.capabilities,
            request.delegation_preference,
        );
        if let Some(config) = config_instructions {
            snapshot.push_developer(
                InstructionSource::new(InstructionSourceKind::ConfigDeveloper, "config developer"),
                &config.developer,
            );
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

pub(super) fn render_native_base(
    catalog: &InstructionCatalog,
    explicit_override: Option<&ExplicitBaseOverride>,
    model_instructions_template: &str,
    wire_api: WireApi,
    delegation_available: bool,
) -> InstructionBlock {
    use InstructionSourceKind::{BuiltInBase, ConfigBaseOverride, ModelBase, ProfileBaseOverride};
    let model_template = model_instructions_template.trim();
    let (kind, label, general_override) = match explicit_override {
        Some(ExplicitBaseOverride::Config(body)) => (
            ConfigBaseOverride,
            "config base override",
            Some(body.as_str()),
        ),
        Some(ExplicitBaseOverride::LegacyProfile(body)) => (
            ProfileBaseOverride,
            "profile base override",
            Some(body.as_str()),
        ),
        None if !model_template.is_empty() => (ModelBase, "model base", Some(model_template)),
        None => (BuiltInBase, "built-in base", None),
    };
    InstructionBlock {
        source: InstructionSource::new(kind, label),
        content: catalog.render_base(
            BackendKind::Native,
            Some(wire_api),
            general_override,
            delegation_available,
        ),
    }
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
    use crate::agent::catalog::BuiltinAgentCatalog;
    use crate::agent::definition::{AgentRootEntry, ResolvedAgentDefinition};
    use crate::instruction::InstructionCapabilities;
    use crate::instruction::{ModeInstructionProfile, load_builtin_catalog};
    use pl_model::model::CatalogModel;
    use pl_tool::skill::{
        SkillCatalog, SkillInvocationPolicy, SkillMetadata, SkillProviderId, SkillResourceBase,
        SkillSourceKind,
    };

    #[test]
    fn model_invocation_policy_controls_root_skill_requirements() {
        let model = CatalogModel::compatible("gpt-6-luna");
        let instructions = std::sync::Arc::new(load_builtin_catalog());
        let builtin_agents = BuiltinAgentCatalog::from_instructions(instructions.clone()).unwrap();
        let agent = ResolvedAgentDefinition::root(AgentRootEntry::Studio, &builtin_agents).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let preference = instructions.delegation_preference(crate::DelegationPreference::Balanced);
        let assemble = |skill_catalog, can_spawn: bool| {
            InstructionAssembler::assemble(InstructionAssemblyRequest {
                catalog: &instructions,
                instructions: None,
                capabilities: InstructionCapabilities::for_native(
                    |id| {
                        matches!(id, "skill_view" | "skills_list")
                            || (can_spawn && id == "spawn_agent")
                    },
                    skill_catalog,
                    false,
                ),
                agent: &agent,
                mode: None,
                model: &model,
                workspace_root: dir.path(),
                current_dir: dir.path(),
                workspace_documents: None,
                delegation_preference: Some(&preference),
            })
            .unwrap()
            .trusted_text()
        };
        let names = [
            "project-communication",
            "subagent-workflow",
            "downstep-rule",
            "lsp-code-navigation",
            "test-quality",
        ];
        let catalog = |model_invocable| SkillCatalog {
            project_dir: dir.path().join(".agents/skills"),
            skills: names
                .into_iter()
                .map(|name| SkillMetadata {
                    name: name.into(),
                    description: "A skill with explicit invocation policy".into(),
                    category: None,
                    platforms: Vec::new(),
                    source: SkillSourceKind::Project,
                    path: dir.path().join(name).join("SKILL.md"),
                    provider_id: SkillProviderId::new("fixture").unwrap(),
                    invocation: SkillInvocationPolicy {
                        model_invocable,
                        user_invocable: true,
                    },
                    resource_base: SkillResourceBase::Directory {
                        path: dir.path().join(name),
                    },
                })
                .collect(),
            warnings: Vec::new(),
            complete: true,
        };
        let user_only_catalog = catalog(false);
        let model_catalog = catalog(true);
        let user_only = assemble(Some(&user_only_catalog), true);
        let model_invocable = assemble(Some(&model_catalog), true);
        assert_eq!(user_only, assemble(None, true));
        assert!(user_only.contains(&preference));
        let solo = assemble(Some(&model_catalog), false);
        assert!(!solo.contains(&preference));
        assert!(!solo.contains("`subagent-workflow`"));
        assert!(solo.contains("`project-communication`"));
        assert!(solo.contains("Stepdown Rule"));
        assert!(!solo.contains("A skill with explicit invocation policy"));
        for name in names {
            assert!(!user_only.contains(&format!("`{name}`")));
            assert!(model_invocable.contains(&format!("`{name}`")));
        }
        assert!(user_only.contains("在用户要求、授权和预算内自主选择执行方式"));
        assert!(user_only.contains("协作分工原则"));
        assert!(user_only.contains("约定尝试次数和交回条件"));
        assert!(user_only.contains("普通报告不能当作批准"));
    }

    #[test]
    fn assembler_omits_unavailable_guidance_and_marks_non_interactive_cli() {
        let model = CatalogModel::compatible("gpt-6-luna");
        let instructions = std::sync::Arc::new(load_builtin_catalog());
        let builtin_agents = BuiltinAgentCatalog::from_instructions(instructions.clone()).unwrap();
        let agent = ResolvedAgentDefinition::root(AgentRootEntry::Studio, &builtin_agents).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let snapshot = InstructionAssembler::assemble(InstructionAssemblyRequest {
            catalog: &instructions,
            instructions: None,
            capabilities: InstructionCapabilities {
                non_interactive: true,
                ..Default::default()
            },
            agent: &agent,
            mode: None,
            model: &model,
            workspace_root: dir.path(),
            current_dir: dir.path(),
            workspace_documents: None,
            delegation_preference: None,
        })
        .unwrap();
        assert!(!snapshot.base.content.contains("协作边界"));
        assert!(snapshot.base.content.contains("## 分阶段验证与证据"));
        assert!(snapshot.base.content.contains("## 工作过程与沟通"));
        assert!(!snapshot.base.content.contains("{{OUTPUT_CHANNEL_RULE}}"));
        let text = snapshot.trusted_text();
        assert!(!text.contains("`project-communication`"));
        assert!(!text.contains("`subagent-workflow`"));
        assert!(
            snapshot
                .developer
                .iter()
                .all(|block| block.source.kind != InstructionSourceKind::RoleGuidance)
        );
        assert!(text.contains("在用户要求、授权和预算内自主选择执行方式"));
        assert!(!text.contains("协作分工原则"));
        assert!(text.contains("non-interactive CLI (`anywk exec`)"));
        assert!(text.contains("there is no next user Turn"));
        assert!(text.contains("Calling `return_control_now` while work remains"));
        assert!(text.contains("call `wait({})` to suspend this step"));
        assert!(!text.contains("finish this response without tool calls"));
        assert!(
            !snapshot
                .developer
                .iter()
                .any(|block| block.source.kind == InstructionSourceKind::Platform)
        );
    }

    #[test]
    fn resident_skill_instruction_is_independent_of_catalog_contents() {
        let model = CatalogModel::compatible("gpt-6-luna");
        let instructions = std::sync::Arc::new(load_builtin_catalog());
        let builtin_agents = BuiltinAgentCatalog::from_instructions(instructions.clone()).unwrap();
        let agent = ResolvedAgentDefinition::root(AgentRootEntry::Studio, &builtin_agents).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let assemble = |catalog: &SkillCatalog| {
            InstructionAssembler::assemble(InstructionAssemblyRequest {
                catalog: &instructions,
                instructions: None,
                capabilities: InstructionCapabilities::for_native(
                    |id| matches!(id, "skill_view" | "skills_list" | "spawn_agent"),
                    Some(catalog),
                    false,
                ),
                agent: &agent,
                mode: None,
                model: &model,
                workspace_root: dir.path(),
                current_dir: dir.path(),
                workspace_documents: None,
                delegation_preference: None,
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
        let delegation = ["delegation", "native-delegation"]
            .map(|name| instructions.document(name).unwrap().body.as_ref())
            .join("\n\n");
        assert!(first.base.content.ends_with(&delegation));
        let skill_block = first
            .developer
            .iter()
            .find(|block| block.source.kind == InstructionSourceKind::Skills)
            .unwrap();
        assert_eq!(skill_block.content, instructions.skills_usage());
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
    fn default_progress_guidance_is_shared_but_channels_are_backend_specific() {
        let catalog = load_builtin_catalog();
        let general = catalog.document("system").unwrap().body.as_ref();
        assert!(general.contains("根智能体和子智能体都在自己的会话中报告进展"));
        assert!(general.contains("首次工具调用前"));
        assert!(!general.contains("无需重复向用户汇报"));
        for delegating in [false, true] {
            let native = catalog.render_base(
                BackendKind::Native,
                Some(WireApi::Responses),
                None,
                delegating,
            );
            let acp = catalog.render_base(BackendKind::Acp, None, None, delegating);
            assert_eq!(native.matches(general).count(), 1);
            assert_eq!(acp.matches(general).count(), 1);
            assert!(native.contains("`commentary`"));
            assert!(!native.contains("普通可见 ACP 消息"));
            assert!(acp.contains("普通可见 ACP 消息"));
            assert!(!acp.contains("`commentary`"));
        }
    }

    #[test]
    fn turn_control_is_shared_by_all_builtin_native_protocols() {
        let instructions = load_builtin_catalog();
        for wire_api in [
            WireApi::Responses,
            WireApi::ChatCompletions,
            WireApi::GeminiGenerateContent,
        ] {
            let base = instructions.render_base(BackendKind::Native, Some(wire_api), None, false);
            assert_eq!(base.matches("## Turn 控制").count(), 1);
            assert!(base.contains("进度文本不会触发下一 Step"));
            assert!(base.contains("在当前 Step 发起实际需要的工具调用"));
            let waiting = base
                .lines()
                .find(|line| line.contains("**等待结果**"))
                .expect("native event wait instructions");
            assert!(waiting.contains("调用 `wait({})`"));
            assert!(waiting.contains("不填 `delayMs`"));
            assert!(waiting.contains("结果到达后自动继续推理"));
            assert!(!base.contains("结束本次响应，无需工具调用"));
            assert!(base.contains("仅在没有内部事件能唤醒且确需延时复查时"));
            assert!(base.contains("`return_control_now` 不是等待"));
            assert!(!base.contains("`end_turn`"));
        }
        let acp = instructions.render_base(BackendKind::Acp, None, None, false);
        assert!(!acp.contains("## Turn 控制"));
        assert!(!acp.contains("`wait({})`"));
        assert!(!acp.contains("`return_control_now`"));
    }

    #[test]
    fn builtin_base_renders_channel_rule_per_wire_api_and_preserves_trim_on_rebind() {
        let mut responses_model = CatalogModel::compatible("gpt-6-luna");
        responses_model
            .spec
            .binding
            .set_transport(pl_model::model::ModelTransportProfile::responses_http());
        let instructions = std::sync::Arc::new(load_builtin_catalog());
        let builtin_agents = BuiltinAgentCatalog::from_instructions(instructions.clone()).unwrap();
        let agent = ResolvedAgentDefinition::root(AgentRootEntry::Studio, &builtin_agents).unwrap();
        let dir = tempfile::tempdir().unwrap();

        let mut snapshot = InstructionAssembler::assemble(InstructionAssemblyRequest {
            catalog: &instructions,
            instructions: None,
            capabilities: InstructionCapabilities::default(),
            agent: &agent,
            mode: None,
            model: &responses_model,
            workspace_root: dir.path(),
            current_dir: dir.path(),
            workspace_documents: None,
            delegation_preference: None,
        })
        .unwrap();

        assert!(!snapshot.base.content.contains("{{OUTPUT_CHANNEL_RULE}}"));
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
        assert!(!snapshot.base.content.contains("协作边界"));

        assert!(snapshot.rebind_model_base(&instructions, "", WireApi::ChatCompletions, false));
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
        assert!(!snapshot.base.content.contains("协作边界"));

        assert!(!snapshot.rebind_model_base(
            &instructions,
            "",
            WireApi::GeminiGenerateContent,
            false
        ));
        assert!(snapshot.rebind_model_base(&instructions, "", WireApi::Responses, false));
        assert!(
            snapshot
                .base
                .content
                .contains("不要输出字面 `<commentary>` 或 `<final>` 标签")
        );
        assert_eq!(snapshot.base_meta.protocol, Some(WireApi::Responses));
        assert_eq!(
            snapshot.base_meta.catalog_revision.as_deref(),
            Some(instructions.revision())
        );
    }

    #[test]
    fn overrides_replace_only_general_base_and_keep_frozen_role_bytes() {
        use InstructionSourceKind as Kind;
        let instructions = std::sync::Arc::new(load_builtin_catalog());
        let builtin_agents = BuiltinAgentCatalog::from_instructions(instructions.clone()).unwrap();
        let agent = ResolvedAgentDefinition::root(AgentRootEntry::Studio, &builtin_agents).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut model = CatalogModel::compatible("test-model");
        model
            .spec
            .binding
            .set_transport(pl_model::model::ModelTransportProfile::responses_http());
        model.spec.metadata.instructions = " model general ".into();
        let assemble = |config: &InstructionsConfig, model: &CatalogModel| {
            InstructionAssembler::assemble(InstructionAssemblyRequest {
                catalog: &instructions,
                instructions: Some(config),
                capabilities: InstructionCapabilities {
                    skills_enabled: true,
                    non_interactive: true,
                    delegation_available: true,
                    ..Default::default()
                },
                agent: &agent,
                mode: Some(ModeInstructionProfile {
                    label: "auto",
                    instructions: "mode instruction",
                }),
                model,
                workspace_root: dir.path(),
                current_dir: dir.path(),
                workspace_documents: None,
                delegation_preference: Some("delegation preference"),
            })
            .unwrap()
        };
        let mut config = InstructionsConfig {
            base_override: " \n configured general \n ".into(),
            developer: "configured developer".into(),
            ..Default::default()
        };
        let mut configured = assemble(&config, &model);
        let body = |name| instructions.document(name).unwrap().body.as_ref();
        let expected_base = |channel, general| {
            [
                body("host-contract"),
                body("native"),
                channel,
                general,
                body("delegation"),
                body("native-delegation"),
            ]
            .join("\n\n")
        };
        assert_eq!(configured.base.source.kind, Kind::ConfigBaseOverride);
        assert_eq!(
            configured.base.content,
            expected_base(body("native-channels"), "configured general")
        );
        assert_eq!(
            configured
                .base_meta
                .explicit_override
                .as_ref()
                .map(ExplicitBaseOverride::body),
            Some("configured general")
        );
        assert_eq!(
            configured
                .developer
                .iter()
                .map(|block| block.source.kind)
                .collect::<Vec<_>>(),
            [
                Kind::AgentDefinition,
                Kind::ModeDefinition,
                Kind::DelegationPreference,
                Kind::SessionInteractivity,
                Kind::Skills,
                Kind::ConfigDeveloper,
            ]
        );
        assert_eq!(configured.developer[0].content, agent.instructions());
        let frozen = configured.developer.clone();
        assert!(configured.rebind_model_base(
            &instructions,
            "other model prompt",
            WireApi::ChatCompletions,
            true
        ));
        assert_eq!(
            configured.base.content,
            expected_base(body("tagged-channels"), "configured general")
        );
        assert_eq!(configured.developer, frozen);
        assert!(!configured.rebind_model_base(
            &instructions,
            "ignored template",
            WireApi::GeminiGenerateContent,
            true
        ));

        config.base_override = " \n ".into();
        let model_override = assemble(&config, &model);
        assert_eq!(model_override.base.source.kind, Kind::ModelBase);
        assert_eq!(
            model_override.base.content,
            expected_base(body("native-channels"), "model general")
        );
        assert!(model_override.base_meta.explicit_override.is_none());

        model.spec.metadata.instructions = "\n ".into();
        let default = assemble(&config, &model);
        assert_eq!(default.base.source.kind, Kind::BuiltInBase);
        assert_eq!(
            default.base.content,
            expected_base(body("native-channels"), body("system"))
        );
    }
}
