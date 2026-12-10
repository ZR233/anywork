//! Feishu admission and adaptation to the independent native conversation owner.
use any_agent::context::ContextContent;
use anyhow::{Context, Result, ensure};
use pl_tool::workspace::{AgentWorkspace, SessionFiles, ToolWorkspace};
use std::sync::{Arc, atomic::Ordering};
use tokio_util::sync::CancellationToken;

use super::{ConnectorManager, feishu_turn::FeishuConversation, owner::ManagedBot};
use crate::{
    agent_host::{configured_model, session::ComposedAgentSession},
    connectors::{
        platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind},
        port::PlatformConversation,
        session::{
            LaneSession, ResidentSession,
            runner::{self, NativeTurn},
        },
        types::{ChatKind, InboundAttachment, InboundDecision},
    },
    studio::{delegation::validate_credential, new_id, runtime::ConnectorTurnResources},
    thread_assembler::{StudioCommandBinding, StudioThreadTools, StudioWorkspaceTools},
};

struct Inbound {
    chat: String,
    message: String,
    sender: String,
    text: String,
    attachments: Vec<InboundAttachment>,
    kind: ChatKind,
}

impl ConnectorManager {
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
        if matches!(decision, InboundDecision::Ignore) {
            return Ok(());
        }
        let managed = self.managed(bot_id).await?;
        let _admission = managed.admission.lock().await;
        self.reject_closed_admission(&managed)?;
        if managed.generation.load(Ordering::Acquire) != generation {
            return Err(isolated_error("stale connector generation"));
        }
        let (chat_id, message_id, open_id, text, attachments, chat_kind, content_hash) =
            match decision {
                InboundDecision::Ignore => return Ok(()),
                InboundDecision::Pairing {
                    open_id,
                    chat_id,
                    display_name,
                    chat_kind,
                } => {
                    if chat_kind == ChatKind::Direct {
                        managed
                            .store
                            .observe_direct(&chat_id, Some(&open_id), display_name.as_deref())
                            .await?;
                    }
                    managed
                        .store
                        .record_pairing(&new_id("pair"), &open_id, display_name.as_deref())
                        .await?;
                    self.request_publish();
                    return Ok(());
                }
                InboundDecision::Execute {
                    chat_id,
                    message_id,
                    open_id,
                    text,
                    attachments,
                    chat_kind,
                    content_hash,
                } => (
                    chat_id,
                    message_id,
                    open_id,
                    text,
                    attachments,
                    chat_kind,
                    content_hash,
                ),
            };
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
            .admit(
                bot_id,
                &chat_id,
                message_id,
                content_hash,
                move |lane, cancel| {
                    Box::pin(async move {
                        let platform = FeishuConversation {
                            manager: &runtime,
                            bot: &id,
                            chat: &payload.chat,
                        };
                        if let Err(error) = runtime
                            .run_connector_message(
                                lane, &id, &managed, &payload, &platform, &cancel,
                            )
                            .await
                        {
                            tracing::warn!(bot_id = id, %error, "connector turn failed");
                            if !cancel.is_cancelled() {
                                let _ = platform
                                    .send_text(
                                        operation(&id, &payload.message, "failure"),
                                        "会话执行失败，请稍后重试。",
                                    )
                                    .await;
                            }
                        }
                    })
                },
            )
            .map_err(isolated_error)
    }

    async fn run_connector_message(
        &self,
        lane: &mut LaneSession,
        bot_id: &str,
        bot: &ManagedBot,
        inbound: &Inbound,
        platform: &impl PlatformConversation,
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
            let id = operation(bot_id, &inbound.message, "new");
            let repeated = bot
                .store
                .runtime_state
                .update(|state| Ok(state.recent_resets.contains(&id)))
                .await?;
            if !repeated {
                lane.retire().await?;
                bot.store
                    .runtime_state
                    .update(|state| {
                        state
                            .active_sessions
                            .insert(inbound.chat.clone(), new_id("connector-session"));
                        state.recent_resets.push_back(id.clone());
                        if state.recent_resets.len() > 128 {
                            state.recent_resets.pop_front();
                        }
                        Ok(())
                    })
                    .await?;
            }
            platform.send_text(id, "已开启新会话。").await?;
            return Ok(());
        }

        let selector = self.model_selector(&bot_config)?;
        let (config, _) = self.inner.config.native_configuration()?;
        let route = config
            .models
            .resolve_route(crate::config::root_agent_route_id(), &selector)?;
        validate_credential(&route)?;
        let search = crate::agent_host::tools::web_search(&config, &route)?;
        let model = configured_model(&route, &config, None, None)?;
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
        let turn_resources = self.turn_resources().context("connector host is closed")?;
        let resources = turn_resources.resources_at(directory.join("resources"));
        let mut content = Vec::with_capacity(1 + 2 * inbound.attachments.len());
        if !inbound.text.is_empty() {
            content.push(ContextContent::Text {
                text: inbound.text.clone().into(),
            });
        }
        let mut attachment_refs = std::collections::HashMap::new();
        for path in platform
            .download_attachments(&id, &inbound.message, &inbound.attachments, cancel)
            .await?
        {
            let reference = resources
                .retain_file(&path, "application/octet-stream")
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
            content.push(ContextContent::Resource { reference });
        }
        let tool_workspace =
            ToolWorkspace::new(AgentWorkspace::local(&workspace).with_session_id(&id));
        let execution = pl_tool::command::ExecutorCommandBackend::local(&workspace)?.binding();
        let mut capabilities = config.runtime.tool_capabilities.clone();
        capabilities.ask_user = false;
        let mut lease = pl_tool::execution_domain::ExecutionDomainLease::new(
            execution.clone(),
            "local",
            Some(paths.clone()),
        )
        .with_patch_capability(
            capabilities
                .workspace_files
                .then(|| tool_workspace.workspace().mutability()),
        );
        if capabilities.exec {
            lease = lease.with_executor_commands(
                pl_tool::environment::ExecutionEnvironment::detect_local(),
                std::collections::BTreeMap::from([(
                    "UV_PROJECT_ENVIRONMENT".into(),
                    workspace
                        .join(paths.python_environment())
                        .to_string_lossy()
                        .into_owned(),
                )]),
                Arc::new(
                    resources
                        .command_archive(Arc::new(execution.files()), directory.join("transfers")),
                ),
            );
        }
        let domains = pl_tool::execution_domain::ThreadExecutionDomains::single(
            tool_workspace.clone(),
            lease,
            "Workspace",
            Some("local".into()),
        )
        .with_local_host_alias()?;
        let binding = StudioCommandBinding {
            execution: execution.clone(),
            domains: Arc::new(domains),
        };
        if lane
            .resident
            .as_ref()
            .is_some_and(|resident| resident.agent.id() != id)
        {
            lane.retire().await?;
        }
        let commands = lane
            .resident
            .as_ref()
            .map(|resident| resident.agent.commands.clone())
            .unwrap_or_else(|| Arc::new(pl_tool::command::CommandProcessManager::unbound()));
        let mut tools = StudioThreadTools::with_command_processes(
            StudioWorkspaceTools {
                binding,
                store: resources.clone(),
                capabilities: capabilities.clone(),
            },
            commands.clone(),
        )
        .await?;
        tools = crate::agent_host::tools::image_generation(
            tools.with_tools(search),
            &config,
            &resources,
        )?;
        if capabilities.skills && config.skills.enabled {
            let catalog = turn_resources
                .freeze_skills(&workspace, &config.skills, cancel.clone())
                .await?;
            tools = tools
                .with_skills(catalog.discovery_sources())?
                .with_local_skill_management(catalog, tool_workspace.clone())?;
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
        let facts = vec![any_agent::thread::RuntimeFact {
            source_id: "connector.reply".into(),
            content: vec![ContextContent::Text {
                text: platform.instructions().into(),
            }],
        }];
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
        // 独立宿主经唯一统计服务绑定身份；不再把裸 CallsStore 当统计入口。
        if lane.resident.is_none() {
            let (agent, files) = self
                .open_connector_session(&turn_resources, id, directory, resources.clone(), commands)
                .await?;
            lane.resident = Some(ResidentSession { agent, files });
        }
        drop(turn_resources);
        let resident = lane
            .resident
            .as_mut()
            .context("connector session was not installed")?;
        if let Err(error) = runner::execute(
            resident,
            platform,
            &resources,
            NativeTurn {
                input_id: operation(bot_id, &inbound.message, "turn"),
                content,
                model,
                tools,
                facts,
            },
            cancel,
        )
        .await
        {
            // The reply stream owns platform delivery after the turn starts. An ambiguous
            // card send must never be followed by a separate replacement message.
            tracing::warn!(%bot_id, %error, "connector native turn or reply failed");
        }
        Ok(())
    }

    async fn open_connector_session(
        &self,
        turn_resources: &ConnectorTurnResources,
        id: String,
        directory: std::path::PathBuf,
        resources: pl_studio_storage::resource_store::FileResourceStore,
        commands: crate::thread_assembler::host_workspace_tools::CommandProcesses,
    ) -> Result<(
        ComposedAgentSession,
        tokio::sync::mpsc::UnboundedReceiver<
            crate::studio::storage::thread_writer::FileDisplayFact,
        >,
    )> {
        // Reject unsupported History before touching Current; open the writer only after maintenance.
        pl_studio_migration::history::prepare_isolated_history(
            &directory.join("history.sqlite"),
            &id,
            &directory,
        )
        .await?;
        turn_resources
            .prepare_current(&id, directory.clone())
            .await?;
        let (file_tx, files) = tokio::sync::mpsc::unbounded_channel();
        let agent = ComposedAgentSession::open(
            id,
            directory,
            self.inner.lanes.history_budget.clone(),
            turn_resources.statistics(),
            resources,
            file_tx,
            commands,
        )
        .await?;
        Ok((agent, files))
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

#[cfg(test)]
mod tests {
    use super::super::test_support::Fixture;
    use crate::agent_host::current_file::{CURRENT_FILE_NAME, CurrentFile};
    #[cfg(feature = "history-migration")]
    use crate::history::{HistoryDemand, HistoryEventKind, HistoryStore};
    use any_agent::thread::current::{RuntimeEpoch, ThreadCurrent};
    use anyhow::{Context, Result};
    use std::sync::Arc;

    async fn seed_schema27_run(path: &std::path::Path, thread: &str) -> Result<()> {
        use sea_orm::{ConnectionTrait, Database, DatabaseBackend, Statement};
        let db = Database::connect(
            pl_studio_storage::history::maintenance::file_options(path, false, true).await?,
        )
        .await?;
        db.execute_unprepared(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../pl-studio-migration/src/history/fixtures/schema27.sql"
        )))
        .await?;
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT INTO history_store_meta VALUES(1,27,'fixture-db',?)",
            [thread.into()],
        ))
        .await?;
        db.execute_unprepared(
            "PRAGMA user_version=3;
             INSERT INTO history_events(seq,event_id,kind,timeline_role,recorded_at,payload_schema,payload_json)
             VALUES(1,'saved-run','run_started',0,1,'anywork.business/1','{}');",
        ).await?;
        db.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn connector_admission_upgrades_legacy_current_and_history_before_strict_open()
    -> Result<()> {
        let fixture = Fixture::new().await?;
        let id = "connector-session-migration";
        let temp = tempfile::tempdir()?;
        let directory = temp.path().to_path_buf();

        let history_path = directory.join("history.sqlite");
        seed_schema27_run(&history_path, id).await?;

        let file = CurrentFile::new(directory.clone(), id.into());
        let mut current = ThreadCurrent::new(id.into(), RuntimeEpoch::new());
        current.snapshot_revision = 7;
        file.save(current).await?;
        let original = tokio::fs::read(directory.join(CURRENT_FILE_NAME)).await?;
        let mut legacy: serde_json::Value = serde_json::from_slice(&original)?;
        legacy["schemaVersion"] = 3.into();
        let legacy = serde_json::to_vec(&legacy)?;
        tokio::fs::write(directory.join(CURRENT_FILE_NAME), &legacy).await?;

        let turn_resources = fixture
            .bots
            .turn_resources()
            .context("missing Bot turn resources")?;
        #[cfg(not(feature = "history-migration"))]
        let history_before = tokio::fs::read(&history_path).await?;
        let opened = fixture
            .bots
            .open_connector_session(
                &turn_resources,
                id.into(),
                directory.clone(),
                turn_resources.resources_at(directory.join("resources")),
                Arc::new(pl_tool::command::CommandProcessManager::unbound()),
            )
            .await;
        #[cfg(not(feature = "history-migration"))]
        {
            let Err(error) = opened else {
                panic!("legacy History was opened without maintenance");
            };
            assert!(
                error
                    .to_string()
                    .contains("official build with History migration enabled")
            );
            assert_eq!(tokio::fs::read(&history_path).await?, history_before);
            assert_eq!(
                tokio::fs::read(directory.join(CURRENT_FILE_NAME)).await?,
                legacy
            );
            assert!(!directory.join("migration-backups").exists());
        }
        #[cfg(feature = "history-migration")]
        {
            let (mut session, files) = opened?;
            drop(files);

            let upgraded: ThreadCurrent =
                serde_json::from_slice(&tokio::fs::read(directory.join(CURRENT_FILE_NAME)).await?)?;
            assert_eq!(upgraded.schema_version, 4);
            assert_eq!(upgraded.thread_id, id);
            assert_eq!(upgraded.snapshot_revision, 7);
            assert_eq!(
                tokio::fs::read(
                    directory
                        .join("migration-backups")
                        .join("current-resource-uuid-v3")
                        .join("current.original.json"),
                )
                .await?,
                legacy
            );
            session.close().await?;

            let reader = HistoryStore::open_reader(&history_path, id, Default::default()).await?;
            assert_eq!(
                reader
                    .read_event("saved-run".into(), HistoryDemand::default())
                    .await?
                    .kind,
                HistoryEventKind::RunStarted
            );
            reader.close().await;
        }

        fixture.shutdown().await?;
        assert!(
            fixture.bots.turn_resources().is_none(),
            "new Bot turn resources must not be available after shutdown"
        );
        Ok(())
    }
}
