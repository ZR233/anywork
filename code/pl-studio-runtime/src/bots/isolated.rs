//! Feishu admission and adaptation to the independent native conversation owner.
use anyhow::{Context, Result, ensure};
use pl_core::{
    context::{ContextContent, ResourceReader},
    thread::ModelStepLimit,
};
use pl_tool::workspace::{AgentWorkspace, SessionFiles, ToolWorkspace};
use std::sync::{Arc, atomic::Ordering};
use tokio_util::sync::CancellationToken;

use super::{BotRuntime, SendAuthority, owner::ManagedBot};
use crate::{
    agent_host::{configured_model, session::ComposedAgentSession},
    connectors::{
        platforms::feishu::{
            protocol::error::{FeishuError, FeishuErrorKind},
            reply_stream::FeishuReplyStream,
        },
        session::{
            LaneSession, ResidentSession,
            reply::{ReplyStream, observe_turn},
        },
        types::{ChatKind, InboundAttachment, InboundDecision},
    },
    resource_store::FileResourceStore,
    studio::{delegation::validate_credential, new_id},
    thread_assembler::{
        StudioCommandBinding, StudioGitBinding, StudioThreadTools, StudioWorkspaceTools,
    },
};

struct Inbound {
    chat: String,
    message: String,
    sender: String,
    text: String,
    attachments: Vec<InboundAttachment>,
    kind: ChatKind,
}

impl BotRuntime {
    pub(crate) async fn connector_config(
        &self,
        bot: &str,
    ) -> Result<super::config::BotConfigFile, FeishuError> {
        Ok(self.managed(bot).await?.config.lock().await.clone())
    }

    pub(super) async fn admit_connector_message(
        &self,
        bot_id: &str,
        generation: u64,
        decision: InboundDecision,
    ) -> Result<(), FeishuError> {
        let InboundDecision::Execute {
            chat_id,
            message_id,
            open_id,
            text,
            attachments,
            chat_kind,
            ..
        } = decision
        else {
            return self.admit_decision(bot_id, generation, decision).await;
        };
        let managed = self.managed(bot_id).await?;
        let _admission = managed.admission.lock().await;
        self.reject_closed_admission(&managed)?;
        if managed.generation.load(Ordering::Acquire) != generation {
            return Err(isolated_error("stale connector generation"));
        }
        let runtime = self.clone();
        let id = bot_id.to_owned();
        let payload = Inbound {
            chat: chat_id.clone(),
            message: message_id.clone(),
            sender: open_id,
            text,
            attachments,
            kind: chat_kind,
        };
        let managed = managed.clone();
        self.inner
            .lanes
            .admit(bot_id, &chat_id, message_id, move |lane, cancel| {
                Box::pin(async move {
                    if let Err(error) = runtime
                        .run_connector_message(lane, &id, &managed, &payload, &cancel)
                        .await
                    {
                        tracing::warn!(bot_id = id, %error, "connector turn failed");
                        if !cancel.is_cancelled() {
                            let _ = runtime
                                .send_message_as(
                                    operation(&id, &payload.message, "failure"),
                                    id.clone(),
                                    payload.chat.clone(),
                                    "会话执行失败，请稍后重试。".into(),
                                    "connector",
                                    SendAuthority::AutoReply,
                                )
                                .await;
                        }
                    }
                })
            })
            .map_err(isolated_error)
    }

    async fn run_connector_message(
        &self,
        lane: &mut LaneSession,
        bot_id: &str,
        bot: &ManagedBot,
        inbound: &Inbound,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let bot_config = bot.config.lock().await.clone();
        let trusted = match inbound.kind {
            ChatKind::Direct => bot_config
                .feishu()
                .trusted_open_ids
                .contains(&inbound.sender),
            ChatKind::Group => bot_config.feishu().trusted_chat_ids.contains(&inbound.chat),
        };
        ensure!(
            bot_config.enabled && trusted,
            "connector authorization was withdrawn"
        );
        if inbound.kind == ChatKind::Direct {
            bot.store
                .observe_direct(&inbound.chat, Some(&inbound.sender), None)
                .await?;
        }
        if inbound.text.trim() == "/new" && inbound.attachments.is_empty() {
            lane.retire().await?;
            bot.store
                .runtime_state
                .update(|state| {
                    state
                        .active_sessions
                        .insert(inbound.chat.clone(), new_id("connector-session"));
                    Ok(())
                })
                .await?;
            self.send_message_as(
                operation(bot_id, &inbound.message, "new"),
                bot_id.to_owned(),
                inbound.chat.clone(),
                "已开启新会话。".into(),
                "connector",
                SendAuthority::AutoReply,
            )
            .await?;
            return Ok(());
        }

        let selector = self.model_selector(&bot_config)?;
        let (config, _) = self.inner.config.native_configuration()?;
        let route = config
            .models
            .resolve_route(crate::config::root_agent_route_id(), &selector)?;
        validate_credential(&route)?;
        let model = configured_model(&route, &config, None, Vec::new())?;
        let id = bot
            .store
            .runtime_state
            .update(|state| {
                Ok(state
                    .active_sessions
                    .entry(inbound.chat.clone())
                    .or_insert_with(|| new_id("connector-session"))
                    .clone())
            })
            .await?;
        ensure!(
            id.starts_with("connector-session-")
                && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "invalid saved connector session identity"
        );
        let container = self.inner.paths.bot_dir(bot_id);
        let directory = container.join("sessions").join(&id);
        let workspace = container.join("workspace");
        for path in [&directory, &workspace] {
            pl_tool::workspace::path_safety::validate_path_for_write_async(&container, path)
                .await?;
            tokio::fs::create_dir_all(path).await?;
        }
        let workspace = dunce::canonicalize(workspace)?;
        let paths = SessionFiles::new(&id);
        for disk in [paths.scratch(), paths.artifacts(), paths.uploads()] {
            tokio::fs::create_dir_all(workspace.join(disk)).await?;
        }
        let resources = FileResourceStore::new(directory.join("resources"));
        let mut content = vec![ContextContent::Text {
            text: inbound.text.clone().into(),
        }];
        let mut attachment_refs = std::collections::HashMap::new();
        for path in self
            .download_inbound_files(bot_id, &id, &inbound.message, &inbound.attachments, cancel)
            .await?
        {
            let bytes = tokio::fs::read(&path).await?;
            let reference = resources
                .retain_bytes(Arc::from(bytes), "application/octet-stream")
                .await?;
            let filename = path
                .file_name()
                .and_then(|name| name.to_str())
                .context("invalid attachment filename")?;
            attachment_refs.insert(
                reference.id().to_owned(),
                (filename.to_owned(), reference.clone()),
            );
            content.push(ContextContent::Text {
                text: format!(
                    "飞书附件已保存到本会话的工作区。请使用文件工具读取原件：{}。资源标识：{}",
                    path.display(),
                    reference.id()
                )
                .into(),
            });
        }
        let tool_workspace =
            ToolWorkspace::new(AgentWorkspace::local(&workspace).with_session_id(&id));
        let commands = pl_tool::command::ExecutorCommandBackend::local(&workspace)?;
        let execution = commands.binding();
        let binding = StudioCommandBinding {
            commands,
            workspace: tool_workspace.clone(),
            access: pl_tool::exec::CommandAccess::HostGranted,
        };
        let host = self.studio_host().context("connector host is closed")?;
        let mut capabilities = config.runtime.tool_capabilities;
        capabilities.ask_user = false;
        let mut tools = StudioThreadTools::with_command_processes(
            StudioWorkspaceTools {
                binding,
                store: resources.clone(),
                host_scratch: directory.join("transfers"),
                capabilities: capabilities.clone(),
            },
            None,
        )
        .await?;
        if capabilities.git {
            tools = tools.with_git(StudioGitBinding {
                config: pl_tool::git::GitWorkspaceConfig::local(workspace.clone())
                    .with_native_credentials(),
                backend: Arc::new(execution.git()),
                credentials: Arc::new(pl_tool::git::NoGitCredentialProvider),
                kinds: pl_tool::git::GitToolKind::all().to_vec(),
                authorization: tool_workspace.authorization(),
            })?;
        }
        if capabilities.skills && config.skills.enabled {
            let catalog = host
                .connector_skills(&workspace, &config.skills, cancel.clone())
                .await?;
            tools = tools
                .with_skills(catalog.discovery_sources())?
                .with_local_skill_management(catalog, tool_workspace.clone())?;
        }
        if lane
            .resident
            .as_ref()
            .is_some_and(|resident| resident.agent.id() != id)
        {
            lane.retire().await?;
        }
        if capabilities.mcp {
            let resolved = self
                .inner
                .config
                .resolve_thread_mcp_snapshot(
                    &crate::McpScope::Host,
                    &workspace,
                    self.inner.paths.home(),
                    None,
                )
                .map_err(|error| anyhow::anyhow!("resolve connector MCP configuration: {error}"))?;
            if lane.mcp.is_some() || !resolved.servers.is_empty() {
                use pl_tool::mcp::{McpAvailabilityKind, McpConnector, McpRuntime};
                let runtime = lane
                    .mcp
                    .get_or_insert_with(|| McpRuntime::new(McpConnector::default()).handle());
                let servers = resolved
                    .servers
                    .iter()
                    .map(|(id, item)| (id.clone(), item.server.clone()))
                    .collect();
                runtime
                    .reconcile_authorized(servers, resolved.authorization)
                    .await?;
                let snapshots = runtime.snapshots().await;
                for (id, entry) in resolved.servers {
                    ensure!(
                        !entry.server.config.required
                            || snapshots.get(&id).is_some_and(
                                |item| item.availability_kind == McpAvailabilityKind::Available
                            ),
                        "required connector MCP server {id} is unavailable"
                    );
                }
                tools = tools.with_mcp(runtime.acquire_turn_lease().await?)?;
            }
        }
        let mut facts = crate::agent_host::tools::session_files_fact(&tool_workspace)
            .into_iter()
            .collect::<Vec<_>>();
        facts.push(pl_core::thread::RuntimeFact {
            source_id: "connector.reply".into(),
            content: vec![ContextContent::Text {
                text: "Replies go directly to Feishu. Use Markdown for text and show_files for attachments. If user input is needed, ask in the final reply and continue when the next message arrives.".into(),
            }],
        });
        let tools = tools.with_tools(
            crate::studio::runtime::session_tools::connector_registrations(
                self.clone(),
                &id,
                crate::studio::runtime::session_tools::ConnectorToolSource {
                    bot_id: bot_id.to_owned(),
                    resources: resources.clone(),
                    attachments: attachment_refs,
                },
            )?,
        );
        let calls = host.connector_calls();
        drop(host);
        let token = self.prepare_auto_reply_token(bot, &inbound.chat).await?;
        let mut reply =
            FeishuReplyStream::new(self.inner.http.clone(), token, inbound.chat.clone());
        if lane.resident.is_none() {
            let (file_tx, files) = tokio::sync::mpsc::unbounded_channel();
            let agent = ComposedAgentSession::open(
                id,
                directory,
                self.inner.lanes.history_budget.clone(),
                &calls,
                resources.clone(),
                file_tx,
            )
            .await?;
            lane.resident = Some(ResidentSession { agent, files });
        }
        let resident = lane
            .resident
            .as_mut()
            .context("connector session was not installed")?;
        while resident.files.try_recv().is_ok() {}
        let session = &resident.agent;
        let output = async {
            session.configure(model, tools, facts).await?;
            let events = session.subscribe();
            observe_turn(
                session.run(
                    operation(bot_id, &inbound.message, "turn"),
                    content,
                    ModelStepLimit::Limited(std::num::NonZeroU32::new(32).unwrap()),
                    cancel.clone(),
                ),
                events,
                &mut reply,
            )
            .await
        }
        .await;
        tracing::debug!(completed = output.is_ok(), "connector execution settled");
        let flushed = session.flush_turn().await;
        tracing::debug!(durable = flushed.is_ok(), "connector history settled");
        let result = async {
            flushed?;
            let text = output?;
            let mut file_failed = false;
            while let Ok(file) = resident.files.try_recv() {
                if let Err(error) = self
                    .deliver_connector_files(bot_id, inbound, &resources, file, cancel)
                    .await
                {
                    tracing::warn!(bot_id, %error, "connector file delivery failed");
                    file_failed = true;
                }
            }
            let text = if file_failed {
                format!("{text}\n\n部分附件发送失败。")
            } else {
                text
            };
            reply.finish(&text).await
        }
        .await;
        if result.is_err() {
            let _ = reply.fail().await;
        }
        result
    }

    async fn deliver_connector_files(
        &self,
        bot_id: &str,
        inbound: &Inbound,
        resources: &FileResourceStore,
        fact: crate::studio::storage::thread_writer::FileDisplayFact,
        cancel: &CancellationToken,
    ) -> Result<()> {
        use crate::channel_output::{ChannelTarget, FileDelivery};
        use pl_tool::file_display::FileDisplayResult;

        for (index, file) in fact.receipt.files.into_iter().enumerate() {
            let FileDisplayResult::Ready {
                resource,
                filename,
                modality,
                ..
            } = file
            else {
                anyhow::bail!("file has no archived deliverable");
            };
            let bytes = resources.read(resource.clone(), cancel.clone()).await?;
            let record = self
                .send_file_as(
                    operation(
                        bot_id,
                        &inbound.message,
                        &format!("{}:{index}", fact.call_id),
                    ),
                    ChannelTarget {
                        adapter: "feishu".into(),
                        account_id: bot_id.to_owned(),
                        conversation_id: inbound.chat.clone(),
                    },
                    FileDelivery {
                        resource,
                        filename,
                        modality,
                    },
                    bytes.to_vec(),
                    cancel,
                )
                .await?;
            ensure!(
                record.status == super::storage::SendRecordStatus::Succeeded,
                "file delivery was not confirmed"
            );
        }
        Ok(())
    }
}

fn operation(bot: &str, message: &str, phase: &str) -> String {
    use sha2::{Digest, Sha256};
    let key = Sha256::digest(format!("{bot}:{message}"));
    format!("connector:{phase}:{}", hex::encode(key))
}

fn isolated_error(error: impl std::fmt::Display) -> FeishuError {
    FeishuError::new(FeishuErrorKind::Unavailable, error.to_string(), true, None)
}
