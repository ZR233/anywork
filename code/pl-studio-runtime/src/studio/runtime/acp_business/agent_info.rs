//! ACP agent information reads the SDK, host and statistics owners without entering command paths.

use anyhow::{Result, ensure};
use pl_acp::{HostInstructionsDelivery, HostInstructionsSnapshot, session as sdk};
use pl_studio_statistics::{AgentId, AgentKey};
use sdk::schema::SessionConfigOptionCategory;

use super::{AcpWorkflowPlanOwner, projection, resources::AcpAccountSummary};
use crate::{
    AcpAgentInfoSnapshot, AcpCapabilitiesSummary, AcpHostInstructionsDelivery,
    AcpHostInstructionsInfo, AcpHostInstructionsState, AcpReportedConfigValue, AcpSessionTarget,
    AcpWorkspaceBindingSummary, AgentBackend, AgentModeSummary, SessionId, StudioError,
};

impl super::StudioAcpHandle<'_> {
    /// Reads a known ACP member or a matching live draft, without opening a connection.
    pub async fn read_agent_info(self, target: AcpSessionTarget) -> Result<AcpAgentInfoSnapshot> {
        self.runtime
            .session_commands
            .reads
            .read_acp_agent_info(target, &self.runtime.session_commands.thread_factory)
            .await
    }
}

impl super::super::SessionReadOwner {
    async fn read_acp_agent_info(
        &self,
        target: AcpSessionTarget,
        factory: &crate::studio::StudioThreadFactory,
    ) -> Result<AcpAgentInfoSnapshot> {
        let stale = || projection::failure(sdk::Error::Stale);
        let session_id = SessionId::new(target.session_id.clone()).map_err(|_| stale())?;

        let member = match self.domain.published_member(&target.thread_id)? {
            Some(member) => Some(member),
            None => self.store.directory_member(&target.thread_id)?,
        };
        let reference = if let Some(member) = &member {
            ensure!(
                member.session.session_id == target.session_id
                    && member.agent.agent_id == target.agent_id,
                stale()
            );
            let AgentBackend::Acp { reference } = &member.agent.backend else {
                return Err(projection::failure(sdk::Error::Unsupported).into());
            };
            Some(reference)
        } else {
            None
        };
        let resources = if let Some(owner) = self.domain.resident_session(&session_id) {
            let resources = owner.resident_acp(&target.thread_id)?;
            if let Some(resources) = &resources {
                ensure!(
                    resources.instance == target.instance
                        && owner
                            .acp_identity(&target.thread_id)
                            .is_some_and(|identity| {
                                identity.session_id == session_id
                                    && identity.agent_id.as_str() == target.agent_id
                            }),
                    stale()
                );
            }
            resources
        } else {
            None
        };
        let workspace_id = member
            .as_ref()
            .map(|member| member.session.workspace_id.as_str())
            .or_else(|| {
                resources
                    .as_ref()
                    .map(|resources| resources.workspace_id.as_str())
            })
            .ok_or_else(|| StudioError::not_found("ACP session"))?;
        self.ensure_member_read_access(&target.thread_id, workspace_id)?;

        let account_id = resources
            .as_ref()
            .map(|resources| resources.account_summary.id.as_str())
            .or_else(|| reference.map(|reference| reference.account_id.as_str()))
            .expect("validated member or draft");
        let account = resources
            .as_ref()
            .map(|resources| resources.account_summary.clone())
            .or_else(|| {
                self.config
                    .read_acp_definitions()
                    .definitions
                    .get(account_id)
                    .map(|entry| AcpAccountSummary::from(&entry.definition))
            });
        let parent_thread_id = member
            .as_ref()
            .and_then(|member| member.parent_thread_id.clone());
        let is_child = parent_thread_id.is_some();
        let role = member
            .as_ref()
            .map_or_else(|| "root".into(), |member| member.agent.role.clone());
        let session = resources
            .as_ref()
            .and_then(|resources| resources.session().ok());
        let (snapshot, latest_turn_host_state) = match (&resources, session) {
            (Some(resources), Some(session)) => {
                let (snapshot, host_state) = session.snapshot_with(|snapshot| {
                    let max_admitted_seq = snapshot
                        .active_run
                        .or_else(|| {
                            snapshot
                                .last_completed
                                .as_ref()
                                .map(|completed| completed.run)
                        })
                        .map_or(0, |run| run.sequence);
                    resources.latest_turn_host_state(max_admitted_seq)
                });
                (Some(snapshot), host_state)
            }
            _ => (None, None),
        };
        let host_mode = if is_child {
            None
        } else if let Some(resources) = &resources {
            resources.workflow_snapshot().and_then(|state| {
                state.mode_id.map(|id| AgentModeSummary {
                    mode_id: id.to_string(),
                    display_name: state.mode_display_name,
                })
            })
        } else {
            let directory = self
                .store
                .product()
                .session_resources_dir_for(workspace_id, &target.thread_id)?;
            AcpWorkflowPlanOwner::read_cold_mode(&directory).await?
        };
        let protocol_cwd = resources
            .as_ref()
            .and_then(|resources| resources.protocol_cwd.get().cloned())
            .or_else(|| reference.map(|reference| reference.cwd.clone()));
        let workspace = if let Some(tools) = resources
            .as_ref()
            .and_then(|resources| resources.workspace_tools.get())
        {
            let binding = &tools.binding;
            Some(AcpWorkspaceBindingSummary {
                business_workspace_root: Some(binding.workspace.root().display().to_string()),
                is_ssh_remote: binding.remote.is_some(),
                execution_target_label: binding
                    .remote
                    .as_ref()
                    .map(|remote| remote.profile.alias.clone())
                    .or_else(|| Some("local".into())),
                protocol_cwd,
            })
        } else if let Some(member) = &member {
            let project = self.store.product().read_project(workspace_id).await?;
            let root = factory.acp_business_root(&target.thread_id, &member.session);
            Some(AcpWorkspaceBindingSummary {
                business_workspace_root: (!root.is_empty()).then_some(root),
                is_ssh_remote: project
                    .as_ref()
                    .is_some_and(|project| project.ssh_alias.is_some()),
                execution_target_label: project
                    .map(|project| project.ssh_alias.unwrap_or_else(|| "local".into())),
                protocol_cwd,
            })
        } else {
            None
        };
        let options = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.config_options.as_deref());
        let config_options = options.map(|options| {
            options
                .iter()
                .map(projection::config_option_detail)
                .collect()
        });
        let modes = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.modes.as_ref());
        let reported_mode = match options {
            Some(options) => reported_config(options, SessionConfigOptionCategory::Mode),
            None => modes.map(projection::legacy_mode),
        };
        let (connection_status, is_live) = match (&resources, &snapshot) {
            (None, _) => ("cold", false),
            // Observation gaps describe delivery to the observer, independently of ACP IO.
            (_, Some(snapshot)) if snapshot.closing && !snapshot.ready => ("ended", false),
            (Some(resources), _) if resources.cancellation.is_cancelled() => ("stopping", true),
            (_, Some(snapshot)) if snapshot.closing => ("stopping", true),
            (_, Some(snapshot)) if snapshot.active_run.is_some() => ("running", true),
            (Some(resources), Some(snapshot))
                if snapshot.ready
                    && resources.park_state().is_some_and(|(_, state)| {
                        use super::resources::ParkState;
                        matches!(
                            state,
                            ParkState::Registered | ParkState::Armed | ParkState::Claimed
                        )
                    }) =>
            {
                ("parked", true)
            }
            (_, Some(snapshot)) if snapshot.ready => ("ready", true),
            _ => ("connecting", true),
        };
        let usage = self.statistics.context_reading(&AgentKey {
            session_id,
            agent_id: AgentId::new(target.agent_id.clone()).map_err(|_| stale())?,
        });
        let last_response = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.last_completed.as_ref())
            .and_then(|completed| completed.result.as_ref().ok());
        let active_mcp_servers = if resources.is_some() {
            factory
                .read_thread_mcp(&target.thread_id)
                .await?
                .servers
                .into_iter()
                .filter(|server| server.lifecycle == crate::ThreadMcpLifecycleKind::Available)
                .map(|server| server.id)
                .collect()
        } else {
            Vec::new()
        };
        let mut info = AcpAgentInfoSnapshot {
            thread_id: target.thread_id,
            agent_id: Some(target.agent_id),
            role,
            is_child,
            parent_thread_id,
            account_id: account_id.to_owned(),
            account_display_name: account.as_ref().map(|account| account.display_name.clone()),
            service_kind: account.map(|account| account.service_kind.into()),
            // A stored association can contain a peer echo from an earlier mount.
            // Display the resident SDK value, for which the mount can supply redactions.
            peer_session_id: snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.session_id.as_ref())
                .map(ToString::to_string),
            connection_status: connection_status.into(),
            is_live,
            server_info: snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.server_info.clone())
                .map(projection::server_info),
            capabilities: snapshot
                .as_ref()
                .filter(|snapshot| snapshot.updated_at.is_some())
                .map(|snapshot| capabilities(&snapshot.capabilities)),
            reported_model: options
                .and_then(|options| reported_config(options, SessionConfigOptionCategory::Model)),
            reported_thought_level: options.and_then(|options| {
                reported_config(options, SessionConfigOptionCategory::ThoughtLevel)
            }),
            reported_mode,
            config_options,
            host_mode,
            context_used: usage.map(|usage| usage.used_tokens),
            context_size: usage.map(|usage| usage.size_tokens),
            completed_turns: snapshot
                .as_ref()
                .filter(|snapshot| snapshot.ready || snapshot.completed_turns > 0)
                .map(|snapshot| snapshot.completed_turns),
            last_stop_reason: last_response
                .map(|response| projection::stop_reason_label(response.stop_reason)),
            host_instructions: host_instructions(
                snapshot.and_then(|snapshot| snapshot.host_instructions),
                resources.is_none(),
            ),
            latest_turn_host_state,
            workspace,
            host_mcp: resources
                .as_ref()
                .map(|resources| resources.host_mcp_summary()),
            active_mcp_servers,
            snapshot_at: crate::studio::unix_seconds(),
        };
        if let Some(resources) = &resources {
            redact_peer_info(&mut info, resources.host_mcp_sensitive_values());
        }
        Ok(info)
    }
}

fn redact_peer_info(info: &mut AcpAgentInfoSnapshot, sensitive_values: &[String]) {
    if sensitive_values.is_empty() {
        return;
    }
    let redact = |text: &mut String| {
        for value in sensitive_values {
            if text.contains(value) {
                *text = text.replace(value, "[redacted]");
            }
        }
    };
    for text in [&mut info.peer_session_id, &mut info.last_stop_reason]
        .into_iter()
        .flatten()
    {
        redact(text);
    }
    if let Some(server) = &mut info.server_info {
        redact(&mut server.name);
        redact(&mut server.version);
        if let Some(title) = &mut server.title {
            redact(title);
        }
    }
    for reported in [
        &mut info.reported_model,
        &mut info.reported_thought_level,
        &mut info.reported_mode,
    ]
    .into_iter()
    .flatten()
    {
        redact(&mut reported.config_id);
        redact(&mut reported.config_name);
        redact(&mut reported.value_id);
        redact(&mut reported.value_label);
    }
    // The detail projects the selected option's label using the original IDs first.
    // Mutating the projected text preserves both that selection and the outer Option.
    for config in info.config_options.iter_mut().flatten() {
        redact(&mut config.id);
        redact(&mut config.name);
        redact(&mut config.current_value_id);
        redact(&mut config.current_value_label);
        for text in config
            .description
            .iter_mut()
            .chain(config.category.iter_mut())
        {
            redact(text);
        }
    }
}

fn capabilities(value: &sdk::schema::AgentCapabilities) -> AcpCapabilitiesSummary {
    AcpCapabilitiesSummary {
        system_prompt: value.session_capabilities.system_prompt.is_some(),
        load_session: value.load_session,
        resume_session: value.session_capabilities.resume.is_some(),
        list_sessions: value.session_capabilities.list.is_some(),
        prompt_image: value.prompt_capabilities.image,
        prompt_audio: value.prompt_capabilities.audio,
        prompt_embedded_context: value.prompt_capabilities.embedded_context,
        mcp_http: value.mcp_capabilities.http,
        mcp_sse: value.mcp_capabilities.sse,
    }
}

fn reported_config(
    options: &[sdk::schema::SessionConfigOption],
    category: SessionConfigOptionCategory,
) -> Option<AcpReportedConfigValue> {
    let option = options
        .iter()
        .find(|option| option.category.as_ref() == Some(&category))?;
    let option = projection::config_option_detail(option);
    (option.kind != "other").then_some(AcpReportedConfigValue {
        config_id: option.id,
        config_name: option.name,
        value_id: option.current_value_id,
        value_label: option.current_value_label,
    })
}

fn host_instructions(
    snapshot: Option<HostInstructionsSnapshot>,
    cold: bool,
) -> AcpHostInstructionsInfo {
    let Some(snapshot) = snapshot else {
        return AcpHostInstructionsInfo {
            delivery: None,
            state: if cold {
                AcpHostInstructionsState::UnavailableCold
            } else {
                AcpHostInstructionsState::None
            },
            merged_text: None,
            char_count: 0,
            byte_count: 0,
        };
    };
    let delivery = match snapshot.delivery {
        HostInstructionsDelivery::SystemPromptAppend => {
            AcpHostInstructionsDelivery::SystemPromptAppend
        }
        HostInstructionsDelivery::AntigravitySystemPromptAppend => {
            AcpHostInstructionsDelivery::AntigravitySystemPromptAppend
        }
        HostInstructionsDelivery::PromptAssistantContext => {
            AcpHostInstructionsDelivery::PromptAssistantContext
        }
    };
    let state = match (delivery, snapshot.sent) {
        (
            AcpHostInstructionsDelivery::SystemPromptAppend
            | AcpHostInstructionsDelivery::AntigravitySystemPromptAppend,
            true,
        ) => AcpHostInstructionsState::DeliveredOnOpen,
        (
            AcpHostInstructionsDelivery::SystemPromptAppend
            | AcpHostInstructionsDelivery::AntigravitySystemPromptAppend,
            false,
        ) => AcpHostInstructionsState::None,
        (AcpHostInstructionsDelivery::PromptAssistantContext, true) => {
            AcpHostInstructionsState::DeliveredWithPrompt
        }
        (AcpHostInstructionsDelivery::PromptAssistantContext, false) => {
            AcpHostInstructionsState::PendingFirstPrompt
        }
    };
    AcpHostInstructionsInfo {
        delivery: Some(delivery),
        state,
        char_count: snapshot.text.chars().count() as u64,
        byte_count: snapshot.text.len() as u64,
        merged_text: Some(snapshot.text.to_string()),
    }
}
