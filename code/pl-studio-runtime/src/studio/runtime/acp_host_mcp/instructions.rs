//! ACP host instruction rendering and workspace instruction attachment.

use anyhow::{Context, Result};

use crate::agent::definition::STUDIO_ROOT_ID;
use crate::instruction::{
    BackendKind, BuiltinRoleKey, InstructionCapabilities, InstructionCatalog, append_instruction,
};

pub(super) fn instructions(
    catalog: &InstructionCatalog,
    config: &crate::config::InstructionsConfig,
    identity: &crate::AgentThreadIdentity,
    cwd: &str,
    delegation_available: bool,
) -> Result<String> {
    let mut text = instruction_base(catalog, config, identity, cwd, None, delegation_available);
    let path = std::path::Path::new(cwd);
    let documents = pl_tool::workspace::load_workspace_instruction_documents(
        path,
        path,
        config.project_doc_max_bytes,
        &config.project_doc_fallback_filenames,
    )?;
    append_documents(&mut text, documents);
    Ok(text)
}

pub(super) fn instruction_base(
    catalog: &InstructionCatalog,
    config: &crate::config::InstructionsConfig,
    identity: &crate::AgentThreadIdentity,
    cwd: &str,
    skill_catalog: Option<&pl_tool::skill::SkillCatalog>,
    delegation_available: bool,
) -> String {
    let mut text = format!(
        "ACP host protocol cwd: {cwd}\nAgent: {}\nRole: {}\n\n",
        identity.agent_id,
        if identity.parent_agent_id.is_some() {
            "child"
        } else {
            "root"
        },
    );
    // ACP 只尊重非空 config.base_override > base.default；绝不注入 Native 模型模板。
    let base_override =
        (!config.base_override.trim().is_empty()).then_some(config.base_override.as_str());
    append_instruction(
        &mut text,
        &catalog.render_base(BackendKind::Acp, None, base_override, delegation_available),
    );
    if identity.parent_agent_id.is_none() {
        append_instruction(&mut text, &catalog.role_body(BuiltinRoleKey::RootMain));
        let model_can_invoke = |name: &str| {
            skill_catalog
                .and_then(|catalog| catalog.find(name))
                .is_some_and(|skill| skill.invocation.model_invocable)
        };
        let caps = InstructionCapabilities {
            delegation_available,
            skills_enabled: skill_catalog.is_some(),
            // ACP 没有 Native 根会话的 skill_view 指引。
            main_native_skill: false,
            main_subagent_skill: model_can_invoke("subagent-workflow"),
            main_communication_skill: model_can_invoke("project-communication"),
            non_interactive: false,
        };
        if let Some(guidance) = catalog.render_role_guidance(BackendKind::Acp, STUDIO_ROOT_ID, caps)
        {
            append_instruction(&mut text, &guidance);
        }
    }
    for block in [&config.developer, &config.user] {
        append_instruction(&mut text, block);
    }
    text
}

fn append_documents(text: &mut String, documents: pl_tool::workspace::WorkspaceInstructions) {
    for document in documents.documents {
        append_instruction(
            text,
            &format!(
                "Project instructions · domain=workspace · {}:\n{}",
                document.path.display(),
                document.content
            ),
        );
    }
}

pub(super) async fn workspace_instructions(
    catalog: &InstructionCatalog,
    config: &crate::config::InstructionsConfig,
    identity: &crate::AgentThreadIdentity,
    cwd: &str,
    tools: &super::super::acp_workspace_tools::WorkspaceTools,
    delegation_available: bool,
) -> Result<String> {
    let binding = &tools.binding;
    let skill_catalog = binding
        .skills
        .as_ref()
        .map(|(catalog, _)| catalog.snapshot());
    let mut text = instruction_base(
        catalog,
        config,
        identity,
        cwd,
        skill_catalog,
        delegation_available,
    );
    let environment = &binding.environment;
    let files = binding
        .workspace
        .workspace()
        .session_files()
        .context("missing session files")?;
    append_instruction(
        &mut text,
        &format!(
            "ACP and its login state run on the Studio host.\n\
         Business execution domain: workspace (the only registered domain; host is unavailable).\n\
         Business execution target: {}; OS: {}; arch: {}; shell dialect: {}; shell executable: {}\n\
         Business workspace root: {}\n\
         Execution-side session files, relative to that business root:\n\
         scratch: {}\nartifacts: {}\ncommands: {}\nuploads: {}\nPython environment: {}\n\
         Workspace host tools retain the real execution identity, permissions, captures and cleanup owner. \
         Do not infer business paths from host cwd or use local tools for an SSH workspace. \
         When presenting or delivering workspace files, reports, exports, or images to the user, proactively call tools.show_files within a single Lua Program so interactive file/image cards appear directly in the timeline without waiting to be asked (do not merely list paths in prose). \
         Use your own image capabilities to inspect local images when available. \
         For an SSH workspace, a remote image path is not a local path. If transfer_file is enabled and authorized, first transfer the image to an authorized Studio host session directory, then inspect the transferred file using your own capabilities. \
         Use tools.exec and the Lua proc functions for directory listing, file reading, and search when enabled. \
         Each tools.exec call requires a single-line purpose in the conversation language: describe the action and target, not the command or a predicted result. \
         Absent commands grant no execution capability. Accepted executions remain owned by this instance.\n",
            if binding.remote.is_some() {
                "SSH"
            } else {
                "local"
            },
            environment.os.as_str(),
            binding.execution.executor().target_info().arch,
            environment.shell.as_str(),
            environment.shell_path_display(),
            binding.workspace.root().display(),
            files.scratch().display(),
            files.artifacts().display(),
            files.commands().display(),
            files.uploads().display(),
            files.python_environment().display(),
        ),
    );
    append_instruction(
        &mut text,
        &crate::repo_source_evidence::instruction(
            binding.workspace.workspace().root(),
            binding.workspace.workspace().project_root(),
        ),
    );
    let documents = pl_tool::workspace_file::load_workspace_instructions(
        &binding.execution.files(),
        config.project_doc_max_bytes,
        &config.project_doc_fallback_filenames,
    )
    .await?;
    append_documents(&mut text, documents);
    if skill_catalog.is_some() {
        append_instruction(
            &mut text,
            "Discover skills_list and skill_view for host skills, including support files. \
            Use skill_manage in Lua only when present.\n",
        );
        append_instruction(&mut text, &catalog.skills_usage());
    }
    Ok(text)
}
