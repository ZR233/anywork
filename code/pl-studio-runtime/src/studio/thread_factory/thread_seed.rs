//! Creation-only instruction capture using the already selected physical workspace services.
use super::{errors::resource_error, thread_tools::PreparedThreadTools};
use crate::{
    agent::definition::ResolvedAgentDefinition,
    instruction::{InstructionAssembler, InstructionAssemblyRequest, ModeInstructionProfile},
    session::ThreadAssemblyError,
};
use any_agent::context::{ContextRecord, OpaquePayload};
use std::path::Path;

/// One Thread's resolved identity plus its optional Mode execution instructions.
///
/// The seed never selects a role: root callers pass the built-in definition or the frozen child
/// Profile definition, and the Mode profile is a separate input that later Mode updates own.
pub(super) struct ThreadInstructionSeed<'a> {
    pub thread_id: &'a str,
    pub config: &'a crate::config::StudioConfig,
    pub model: &'a pl_model::model::CatalogModel,
    pub root: &'a Path,
    pub agent: &'a ResolvedAgentDefinition,
    pub mode: Option<ModeInstructionProfile<'a>>,
    pub delegation: Option<crate::DelegationSettings>,
    pub resources: &'a PreparedThreadTools,
    pub non_interactive: bool,
    pub delegation_available: bool,
    /// 本进程已安装的指令资源；Agent 正文、Mode 与委派正文都从它渲染。
    pub instructions: std::sync::Arc<crate::instruction::InstructionCatalog>,
}

pub(super) async fn capture(
    seed: ThreadInstructionSeed<'_>,
) -> Result<(Vec<ContextRecord>, OpaquePayload), ThreadAssemblyError> {
    let config = seed.config.instructions.clone();
    let root = seed.root.to_owned();
    let documents = match &seed.resources.remote {
        Some(_) => pl_tool::workspace::WorkspaceInstructions {
            documents: Vec::new(),
        },
        None => {
            let config = config.clone();
            let root = root.clone();
            tokio::task::spawn_blocking(move || {
                pl_tool::workspace::load_workspace_instruction_documents(
                    &root,
                    &root,
                    config.project_doc_max_bytes,
                    &config.project_doc_fallback_filenames,
                )
            })
            .await?
            .map_err(|error| resource_error("read workspace instruction documents", error))?
        }
    };
    let model = seed.model.clone();
    let agent = seed.agent.clone();
    let mode = seed
        .mode
        .map(|mode| (mode.label.to_owned(), mode.instructions.to_owned()));
    let catalog = seed.resources.catalog.clone();
    let capabilities = crate::instruction::InstructionCapabilities::for_native(
        |id| match id {
            "spawn_agent" => seed.delegation_available,
            id => seed.resources.tools.has_tool(id),
        },
        None,
        seed.non_interactive,
    );
    let instructions = seed.instructions;
    let delegation_preference = seed.delegation.and_then(|selection| {
        crate::studio::delegation::preference_prompt(selection, |preference| {
            instructions.delegation_preference(preference)
        })
    });
    let snapshot = tokio::task::spawn_blocking(move || {
        let mode = mode
            .as_ref()
            .map(|(label, instructions)| ModeInstructionProfile {
                label,
                instructions,
            });
        InstructionAssembler::assemble(InstructionAssemblyRequest {
            catalog: &instructions,
            instructions: Some(&config),
            capabilities: crate::instruction::InstructionCapabilities {
                skills: catalog.as_ref().map(|catalog| catalog.snapshot()),
                ..capabilities
            },
            agent: &agent,
            mode,
            model: &model,
            workspace_root: &root,
            current_dir: &root,
            workspace_documents: Some(&documents),
            delegation_preference: delegation_preference.as_deref(),
        })
    })
    .await??;
    let payload = crate::instruction::encode_snapshot(&snapshot)
        .map_err(|error| resource_error("freeze instruction sources", error))?;
    let records = snapshot.context_records(seed.thread_id);
    Ok((records, payload))
}

pub(super) async fn remote_project_fact(
    remote: &pl_tool::remote::SshWorkspaceBinding,
    config: &crate::config::InstructionsConfig,
) -> Result<any_agent::thread::RuntimeFact, ThreadAssemblyError> {
    let documents = pl_tool::workspace_file::load_workspace_instructions(
        &remote.files(),
        config.project_doc_max_bytes,
        &config.project_doc_fallback_filenames,
    )
    .await
    .map_err(|error| resource_error("read SSH workspace instruction documents", error))?;
    let content = documents
        .documents
        .into_iter()
        .filter_map(|document| {
            let body = document.content.trim();
            (!body.is_empty()).then(|| any_agent::context::ContextContent::Text {
                text: format!(
                    "# Project instructions · domain=workspace · {}\n{body}",
                    document.path.display()
                )
                .into(),
            })
        })
        .collect();
    Ok(any_agent::thread::RuntimeFact {
        source_id: crate::instruction::PROJECT_INSTRUCTIONS_SOURCE.into(),
        content,
    })
}
