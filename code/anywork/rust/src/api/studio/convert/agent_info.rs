use crate::api::studio::types::*;
use pl_studio_runtime as p;

impl From<p::NativeAgentInfoSnapshot> for BridgeNativeAgentInfoSnapshot {
    fn from(value: p::NativeAgentInfoSnapshot) -> Self {
        Self {
            thread_id: value.thread_id,
            role: value.role,
            is_child: value.is_child,
            parent_thread_id: value.parent_thread_id,
            agent: value.agent.map(Into::into),
            mode: value.mode.map(Into::into),
            model_route: value
                .model_route
                .map(super::thread_stream::model_route_snapshot),
            model_route_frozen: value.model_route_frozen,
            latest_runtime_model: value.latest_runtime_model.map(Into::into),
            workspace: value.workspace.map(Into::into),
            prompt: value.prompt.into(),
            delegation_mode: value.delegation_mode,
            delegation_preference: value.delegation_preference,
            active_skills: value.active_skills,
            active_mcp_servers: value.active_mcp_servers,
            active_lsp_servers: value.active_lsp_servers,
            owner_epoch: value.owner_epoch,
            meta_revision: value.meta_revision,
            snapshot_at: value.snapshot_at,
        }
    }
}

impl From<p::AgentIdentitySummary> for BridgeAgentIdentitySummary {
    fn from(value: p::AgentIdentitySummary) -> Self {
        Self {
            definition_id: value.definition_id,
            display_name: value.display_name,
            source: value.source,
            scope: value.scope,
            revision: value.revision,
        }
    }
}

impl From<p::AgentModeSummary> for BridgeAgentModeSummary {
    fn from(value: p::AgentModeSummary) -> Self {
        Self {
            mode_id: value.mode_id,
            display_name: value.display_name,
        }
    }
}

impl From<p::AgentRuntimeModelSummary> for BridgeAgentRuntimeModelSummary {
    fn from(value: p::AgentRuntimeModelSummary) -> Self {
        Self {
            model_id: value.model_id,
            context_window: value.context_window,
            max_context_window: value.max_context_window,
            auto_compact_limit: value.auto_compact_limit,
        }
    }
}

impl From<p::AgentWorkspaceSummary> for BridgeAgentWorkspaceSummary {
    fn from(value: p::AgentWorkspaceSummary) -> Self {
        Self {
            mode: value.mode,
            workspace_root: value.workspace_root,
            project_root: value.project_root,
            writable_paths: value.writable_paths,
            read_only_within_project: value.read_only_within_project,
        }
    }
}

impl From<p::NativePromptInfo> for BridgeNativePromptInfo {
    fn from(value: p::NativePromptInfo) -> Self {
        Self {
            status: value.status.into(),
            origin: value.origin.map(Into::into),
            merged_system_prompt: value.merged_system_prompt,
            content_hash: value.content_hash,
            char_count: value.char_count,
            byte_count: value.byte_count,
            trusted_blocks: value.trusted_blocks.into_iter().map(Into::into).collect(),
            user_context_blocks: value
                .user_context_blocks
                .into_iter()
                .map(Into::into)
                .collect(),
        }
    }
}

impl From<p::NativePromptStatus> for BridgeNativePromptStatus {
    fn from(value: p::NativePromptStatus) -> Self {
        match value {
            p::NativePromptStatus::Available => Self::Available,
            p::NativePromptStatus::NotInitialized => Self::NotInitialized,
            p::NativePromptStatus::UnavailableCold => Self::UnavailableCold,
        }
    }
}

impl From<p::NativePromptOrigin> for BridgeNativePromptOrigin {
    fn from(value: p::NativePromptOrigin) -> Self {
        match value {
            p::NativePromptOrigin::Resident => Self::Resident,
            p::NativePromptOrigin::SavedCurrent => Self::SavedCurrent,
        }
    }
}

impl From<p::PromptSourceBlock> for BridgePromptSourceBlock {
    fn from(value: p::PromptSourceBlock) -> Self {
        Self {
            kind: value.kind,
            label: value.label,
            path: value.path,
            content: value.content,
            char_count: value.char_count,
        }
    }
}

impl From<p::AcpAgentInfoSnapshot> for BridgeAcpAgentInfoSnapshot {
    fn from(value: p::AcpAgentInfoSnapshot) -> Self {
        Self {
            thread_id: value.thread_id,
            agent_id: value.agent_id,
            role: value.role,
            is_child: value.is_child,
            parent_thread_id: value.parent_thread_id,
            account_id: value.account_id,
            account_display_name: value.account_display_name,
            service_kind: value.service_kind,
            peer_session_id: value.peer_session_id,
            connection_status: value.connection_status,
            is_live: value.is_live,
            activity: value.activity.into(),
            server_info: value.server_info.map(super::acp_business::server_info),
            capabilities: value.capabilities.map(Into::into),
            reported_model: value.reported_model.map(Into::into),
            reported_thought_level: value.reported_thought_level.map(Into::into),
            reported_mode: value.reported_mode.map(Into::into),
            config_options: value
                .config_options
                .map(|items| items.into_iter().map(Into::into).collect()),
            host_mode: value.host_mode.map(Into::into),
            context_used: value.context_used,
            context_size: value.context_size,
            completed_turns: value.completed_turns,
            last_stop_reason: value.last_stop_reason,
            host_instructions: value.host_instructions.into(),
            latest_turn_host_state: value.latest_turn_host_state.map(Into::into),
            workspace: value.workspace.map(Into::into),
            host_mcp: value.host_mcp.map(Into::into),
            active_mcp_servers: value.active_mcp_servers,
            snapshot_at: value.snapshot_at,
        }
    }
}

impl From<p::AcpCapabilitiesSummary> for BridgeAcpCapabilitiesSummary {
    fn from(value: p::AcpCapabilitiesSummary) -> Self {
        Self {
            system_prompt: value.system_prompt,
            load_session: value.load_session,
            resume_session: value.resume_session,
            list_sessions: value.list_sessions,
            prompt_image: value.prompt_image,
            prompt_audio: value.prompt_audio,
            prompt_embedded_context: value.prompt_embedded_context,
            mcp_http: value.mcp_http,
            mcp_sse: value.mcp_sse,
        }
    }
}

impl From<p::AcpReportedConfigValue> for BridgeAcpReportedConfigValue {
    fn from(value: p::AcpReportedConfigValue) -> Self {
        Self {
            config_id: value.config_id,
            config_name: value.config_name,
            value_id: value.value_id,
            value_label: value.value_label,
        }
    }
}

impl From<p::AcpConfigOptionDetail> for BridgeAcpConfigOptionDetail {
    fn from(value: p::AcpConfigOptionDetail) -> Self {
        Self {
            id: value.id,
            name: value.name,
            description: value.description,
            category: value.category,
            kind: value.kind,
            current_value_id: value.current_value_id,
            current_value_label: value.current_value_label,
            option_count: value.option_count,
        }
    }
}

impl From<p::AcpHostInstructionsInfo> for BridgeAcpHostInstructionsInfo {
    fn from(value: p::AcpHostInstructionsInfo) -> Self {
        Self {
            delivery: value.delivery.map(Into::into),
            state: value.state.into(),
            merged_text: value.merged_text,
            char_count: value.char_count,
            byte_count: value.byte_count,
        }
    }
}

impl From<p::AcpHostInstructionsDelivery> for BridgeAcpHostInstructionsDelivery {
    fn from(value: p::AcpHostInstructionsDelivery) -> Self {
        match value {
            p::AcpHostInstructionsDelivery::SystemPromptAppend => Self::SystemPromptAppend,
            p::AcpHostInstructionsDelivery::AntigravitySystemPromptAppend => {
                Self::AntigravitySystemPromptAppend
            }
            p::AcpHostInstructionsDelivery::PromptAssistantContext => Self::PromptAssistantContext,
        }
    }
}

impl From<p::AcpHostInstructionsState> for BridgeAcpHostInstructionsState {
    fn from(value: p::AcpHostInstructionsState) -> Self {
        match value {
            p::AcpHostInstructionsState::DeliveredOnOpen => Self::DeliveredOnOpen,
            p::AcpHostInstructionsState::DeliveredWithPrompt => Self::DeliveredWithPrompt,
            p::AcpHostInstructionsState::PendingFirstPrompt => Self::PendingFirstPrompt,
            p::AcpHostInstructionsState::UnavailableCold => Self::UnavailableCold,
            p::AcpHostInstructionsState::None => Self::None,
        }
    }
}

impl From<p::AcpLatestTurnHostState> for BridgeAcpLatestTurnHostState {
    fn from(value: p::AcpLatestTurnHostState) -> Self {
        Self {
            content: value.content,
            workflow_revision: value.workflow_revision,
            run_sequence: value.run_sequence,
        }
    }
}

impl From<p::AcpWorkspaceBindingSummary> for BridgeAcpWorkspaceBindingSummary {
    fn from(value: p::AcpWorkspaceBindingSummary) -> Self {
        Self {
            business_workspace_root: value.business_workspace_root,
            is_ssh_remote: value.is_ssh_remote,
            execution_target_label: value.execution_target_label,
            protocol_cwd: value.protocol_cwd,
        }
    }
}

impl From<p::AcpHostMcpSummary> for BridgeAcpHostMcpSummary {
    fn from(value: p::AcpHostMcpSummary) -> Self {
        Self {
            injected: value.injected,
            transport: value.transport,
            tool_count: value.tool_count,
            observed_tool_calls: value.observed_tool_calls,
        }
    }
}
