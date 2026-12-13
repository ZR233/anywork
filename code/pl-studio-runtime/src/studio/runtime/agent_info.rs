//! Native agent information is projected from an existing owner cut or saved Current.

use any_agent::thread::{AgentHost, ThreadSnapshot};
use anyhow::Result;
use pl_protocol::LabeledEnum;

use super::StudioRuntime;
use crate::agent::definition::{AgentDefinitionOrigin, AgentDefinitionScope};
use crate::instruction::{self, InstructionBlock, InstructionSnapshot, InstructionSourceKind};
use crate::studio::{model_route, workspace_receipt};
use crate::{
    AgentIdentitySummary, AgentModeSummary, AgentRuntimeModelSummary, AgentWorkspaceSummary,
    NativeAgentInfoSnapshot, NativePromptInfo, NativePromptOrigin, NativePromptStatus,
    PromptSourceBlock, Thread,
};
use pl_studio_session::thread_projection;

impl StudioRuntime {
    /// Reads the current Native Agent identity and frozen instructions without activating it.
    pub async fn read_thread_agent_info(&self, thread_id: &str) -> Result<NativeAgentInfoSnapshot> {
        self.session_commands
            .reads
            .read_thread_agent_info(
                thread_id,
                &self.session_commands.thread_factory,
                &self.tools.lsp_state,
            )
            .await
    }
}

impl super::SessionReadOwner {
    async fn read_thread_agent_info(
        &self,
        thread_id: &str,
        factory: &crate::studio::StudioThreadFactory,
        lsp: &super::lsp::LspStateRuntime,
    ) -> Result<NativeAgentInfoSnapshot> {
        let thread = self
            .read_protocol_thread(thread_id)
            .await
            .map_err(|error| {
                if matches!(
                    error.downcast_ref::<crate::session::ThreadAssemblyError>(),
                    Some(crate::session::ThreadAssemblyError::UnsupportedBackend {
                        backend: crate::AgentBackendKind::Acp,
                    })
                ) {
                    crate::StudioError::invalid_argument(
                        "Native agent info does not support ACP sessions",
                    )
                    .into()
                } else {
                    error
                }
            })?;
        self.ensure_member_read_access(&thread.id, &thread.workspace_id)?;
        let resident = || {
            self.session_of(thread_id)
                .and_then(|session| session.observed_thread(thread_id))
        };
        let cut = if let Some(handle) = resident() {
            Some(NativeCut::resident(&handle))
        } else {
            let current = self.store.load_current_read_only(&thread).await;
            // Prefer a newly published owner if it appeared during the cold read.
            if let Some(handle) = resident() {
                Some(NativeCut::resident(&handle))
            } else {
                current?.map(|current| {
                    let state = current.state.to_paused_snapshot();
                    NativeCut {
                        owner_epoch: current.saved_runtime_epoch.to_string(),
                        revision: current.snapshot_revision,
                        origin: NativePromptOrigin::SavedCurrent,
                        state,
                    }
                })
            }
        };
        let project_root = if thread.parent_thread_id.is_none() {
            self.store
                .product()
                .read_project(&thread.workspace_id)
                .await?
                .map(|project| project.path)
        } else {
            None
        };
        let mut info = project_agent_info(&thread, cut.as_ref(), project_root)?;
        if let Ok((config, _)) = self.config.read_with_catalog() {
            model_route::annotate_availability(info.model_route.as_mut(), &thread, &config.config)?;
        }
        if cut.is_some_and(|cut| cut.origin == NativePromptOrigin::Resident) {
            info.active_mcp_servers = factory
                .read_thread_mcp(thread_id)
                .await?
                .servers
                .into_iter()
                .filter(|server| server.lifecycle == crate::ThreadMcpLifecycleKind::Available)
                .map(|server| server.id)
                .collect();
            info.active_lsp_servers = lsp
                .read_thread(thread_id)
                .servers
                .into_iter()
                .filter(|server| matches!(server.state, crate::StudioLspServerState::Available(_)))
                .map(|server| server.id)
                .collect();
        }
        Ok(info)
    }
}

#[cfg(test)]
#[path = "agent_info_tests.rs"]
mod tests;

struct NativeCut {
    owner_epoch: String,
    revision: u64,
    origin: NativePromptOrigin,
    state: ThreadSnapshot,
}

impl NativeCut {
    fn resident(handle: &AgentHost) -> Self {
        let state = handle.snapshot();
        Self {
            owner_epoch: handle.runtime_epoch().to_string(),
            revision: state.observation_revision,
            origin: NativePromptOrigin::Resident,
            state,
        }
    }
}

fn project_agent_info(
    thread: &Thread,
    cut: Option<&NativeCut>,
    project_root: Option<String>,
) -> Result<NativeAgentInfoSnapshot> {
    let is_child = thread.parent_thread_id.is_some();
    let state = cut.map(|cut| &cut.state);
    let extension = |key| {
        state
            .and_then(|state| state.extensions.get(key))
            .map(|record| &record.payload)
    };
    let instructions = extension(instruction::INSTRUCTIONS_EXTENSION)
        .map(instruction::decode_snapshot)
        .transpose()?;
    let profile = state
        .filter(|_| is_child)
        .map(model_route::saved_profile)
        .transpose()?
        .flatten()
        .map(|(profile, _)| profile);
    let mode = if let Some(payload) = extension("studio.mode") {
        let saved = crate::mode::decode_mode_snapshot(payload)?;
        Some(AgentModeSummary {
            mode_id: saved.definition.id.to_string(),
            display_name: Some(saved.definition.display_name),
        })
    } else {
        thread.mode.as_ref().map(|id| AgentModeSummary {
            mode_id: id.to_string(),
            display_name: None,
        })
    };
    let workspace = if let Some(payload) = extension(workspace_receipt::EXTENSION) {
        let receipt = workspace_receipt::from_payload(payload)?;
        Some(AgentWorkspaceSummary {
            mode: receipt.mode.label().into(),
            workspace_root: Some(receipt.root),
            project_root: Some(receipt.project_root),
            read_only_within_project: receipt.writable_paths.as_ref().is_some_and(Vec::is_empty),
            writable_paths: receipt.writable_paths,
        })
    } else if !is_child {
        Some(AgentWorkspaceSummary {
            mode: thread.workspace_mode.label().into(),
            workspace_root: (!thread.workspace_path.is_empty())
                .then(|| thread.workspace_path.clone()),
            project_root,
            writable_paths: None,
            read_only_within_project: false,
        })
    } else {
        None
    };
    Ok(NativeAgentInfoSnapshot {
        thread_id: thread.id.clone(),
        role: thread.role.clone(),
        is_child,
        parent_thread_id: thread.parent_thread_id.clone(),
        agent: instructions.as_ref().map(identity_summary).or_else(|| {
            profile.map(|profile| AgentIdentitySummary {
                definition_id: profile.profile_id,
                display_name: Some(profile.display_name),
                source: profile.source,
                scope: Some("child".into()),
                revision: Some(profile.revision),
            })
        }),
        mode,
        model_route: state.map(model_route::projected).transpose()?.flatten(),
        model_route_frozen: is_child,
        latest_runtime_model: state
            .and_then(|state| state.usage_summary.binding.as_ref())
            .map(|binding| AgentRuntimeModelSummary {
                model_id: (!binding.model.is_empty()).then(|| binding.model.clone()),
                context_window: binding.context_window,
                max_context_window: binding.max_context_window,
                auto_compact_limit: binding.auto_compact_limit,
            }),
        workspace,
        prompt: prompt_info(instructions, cut.map(|cut| cut.origin)),
        delegation_mode: Some(thread.delegation_mode.label().into()),
        delegation_preference: Some(thread.delegation_preference.label().into()),
        active_skills: state
            .map(thread_projection::active_skills)
            .transpose()?
            .unwrap_or_default(),
        active_mcp_servers: Vec::new(),
        active_lsp_servers: Vec::new(),
        owner_epoch: cut.map(|cut| cut.owner_epoch.clone()),
        meta_revision: cut.map(|cut| cut.revision),
        snapshot_at: crate::studio::unix_seconds(),
    })
}

fn identity_summary(snapshot: &InstructionSnapshot) -> AgentIdentitySummary {
    let identity = &snapshot.agent;
    AgentIdentitySummary {
        definition_id: identity.id.clone(),
        display_name: snapshot
            .developer
            .iter()
            .find(|block| block.source.kind == InstructionSourceKind::AgentDefinition)
            .map(|block| block.source.label.clone()),
        source: match identity.origin {
            AgentDefinitionOrigin::Builtin => "builtin",
            AgentDefinitionOrigin::Profile => "profile",
            AgentDefinitionOrigin::Migrated => "migrated",
        }
        .into(),
        scope: Some(
            match identity.scope {
                AgentDefinitionScope::Root => "root",
                AgentDefinitionScope::Child => "child",
            }
            .into(),
        ),
        revision: Some(identity.revision.clone()),
    }
}

fn prompt_info(
    snapshot: Option<InstructionSnapshot>,
    origin: Option<NativePromptOrigin>,
) -> NativePromptInfo {
    let Some(snapshot) = snapshot else {
        return NativePromptInfo {
            status: if origin == Some(NativePromptOrigin::Resident) {
                NativePromptStatus::NotInitialized
            } else {
                NativePromptStatus::UnavailableCold
            },
            origin: None,
            merged_system_prompt: None,
            content_hash: None,
            char_count: 0,
            byte_count: 0,
            trusted_blocks: Vec::new(),
            user_context_blocks: Vec::new(),
        };
    };
    let merged = snapshot.trusted_text();
    NativePromptInfo {
        status: NativePromptStatus::Available,
        origin,
        content_hash: Some(snapshot.trusted_content_hash()),
        char_count: merged.chars().count() as u64,
        byte_count: merged.len() as u64,
        merged_system_prompt: Some(merged),
        trusted_blocks: std::iter::once(snapshot.base)
            .chain(snapshot.developer)
            .map(source_block)
            .collect(),
        user_context_blocks: snapshot.user.into_iter().map(source_block).collect(),
    }
}

fn source_block(block: InstructionBlock) -> PromptSourceBlock {
    let kind = serde_json::to_value(block.source.kind)
        .expect("instruction source kind serializes")
        .as_str()
        .expect("instruction source kind is a string")
        .to_owned();
    PromptSourceBlock {
        kind,
        label: block.source.label,
        path: block.source.path,
        char_count: block.content.chars().count() as u64,
        content: block.content,
    }
}
