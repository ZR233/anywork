//! Host assembly of one connector lane: session, skills, tools and MCP.
//!
//! The connector owner keeps admission, lanes, platform delivery, persistence and the
//! inbound failure reply; this adapter only supplies the resident state a lane's turns
//! run on, and retires it.
use crate::connectors::port::PlatformConversation;
use crate::connectors::types::ChatKind;
use any_agent::context::ContextContent;
use anyhow::{Context, Result, ensure};
use pl_studio_connectors::manager::{
    ConnectorLaneHost, ConnectorLaneTurn, ConnectorTurnBackend, connector_operation,
};
use pl_studio_connectors::native_turn::{self, NativeTurn};
use pl_tool::workspace::{AgentWorkspace, SessionFiles, ToolWorkspace};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use super::session::{ConversationState, LaneSession, ResidentSession};
use crate::{
    agent_host::configured_model,
    session::{StudioCommandBinding, StudioThreadTools, StudioWorkspaceTools},
    studio::{delegation::validate_credential, new_id},
};

/// Creates the host's resident state for each connector lane.
pub(crate) struct StudioConnectorTurnBackend {
    config: crate::config::ConfigRuntime,
    account_usage: crate::studio::runtime::AccountUsageRuntime,
    home: std::path::PathBuf,
    turn_resources: Arc<crate::studio::runtime::ConnectorTurnResources>,
    instructions: Arc<crate::instruction::InstructionCatalog>,
}

impl StudioConnectorTurnBackend {
    #[cfg(test)]
    pub(crate) fn resources_for_test(
        &self,
    ) -> &Arc<crate::studio::runtime::ConnectorTurnResources> {
        &self.turn_resources
    }

    pub(crate) fn new(
        config: crate::config::ConfigRuntime,
        account_usage: crate::studio::runtime::AccountUsageRuntime,
        home: std::path::PathBuf,
        turn_resources: Arc<crate::studio::runtime::ConnectorTurnResources>,
        instructions: Arc<crate::instruction::InstructionCatalog>,
    ) -> Self {
        Self {
            config,
            account_usage,
            home,
            turn_resources,
            instructions,
        }
    }
}

impl ConnectorTurnBackend for StudioConnectorTurnBackend {
    fn open_lane(&self) -> Box<dyn ConnectorLaneHost> {
        Box::new(StudioConnectorLane {
            config: self.config.clone(),
            account_usage: self.account_usage.clone(),
            home: self.home.clone(),
            turn_resources: self.turn_resources.clone(),
            instructions: self.instructions.clone(),
            session: LaneSession::default(),
        })
    }
}

/// One connector lane's resident state and the turns it runs.
struct StudioConnectorLane {
    config: crate::config::ConfigRuntime,
    account_usage: crate::studio::runtime::AccountUsageRuntime,
    home: std::path::PathBuf,
    turn_resources: Arc<crate::studio::runtime::ConnectorTurnResources>,
    instructions: Arc<crate::instruction::InstructionCatalog>,
    session: LaneSession,
}

impl ConnectorLaneHost for StudioConnectorLane {
    fn run<'a>(
        &'a mut self,
        turn: ConnectorLaneTurn<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(self.run_turn(turn))
    }

    fn retire(&mut self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
        Box::pin(self.session.retire())
    }
}

impl StudioConnectorLane {
    async fn run_turn<'a>(&'a mut self, turn: ConnectorLaneTurn<'a>) -> Result<()> {
        let manager = turn.manager;
        let bot = turn.bot;
        let bot_id = turn.bot_id;
        let platform = turn.platform;
        let cancel = turn.cancel;
        let bot_config = bot.config.lock().await.clone();
        let trusted = match turn.chat_kind {
            ChatKind::Direct => bot_config.feishu().trusted_open_ids.contains(turn.open_id),
            ChatKind::Group => bot_config.feishu().trusted_chat_ids.contains(turn.chat_id),
        };
        ensure!(
            bot_config.enabled && trusted,
            "connector authorization was withdrawn"
        );
        if turn.chat_kind == ChatKind::Direct {
            bot.store
                .runtime_state
                .observe_direct(turn.chat_id, Some(turn.open_id), None)
                .await?;
        }
        if turn.text.trim() == "/new" && turn.attachments.is_empty() {
            let id = connector_operation(bot_id, turn.message_id, "new");
            let repeated = bot.store.runtime_state.has_reset(&id).await?;
            if !repeated {
                self.session.retire().await?;
                bot.store
                    .runtime_state
                    .reset_session(turn.chat_id.to_owned(), id.clone(), || {
                        new_id("connector-session")
                    })
                    .await?;
            }
            platform.send_text(id, "已开启新会话。").await?;
            return Ok(());
        }

        let selector = manager.model_selector(&bot_config)?;
        let (config_snapshot, _) = self.config.native_snapshot()?;
        let config = &config_snapshot.config;
        let route = config
            .models
            .resolve_route(crate::config::root_agent_route_id(), &selector)?;
        validate_credential(&route)?;
        let search = crate::agent_host::tools::web_search(config, &route)?;
        let quota_observation =
            config_snapshot
                .usage_query_revision(&route.account_id)
                .map(
                    |query_revision| crate::agent_host::quota::NativeQuotaObservation {
                        account_usage: self.account_usage.clone(),
                        query_revision,
                    },
                );
        let model = configured_model(
            &route,
            None,
            None,
            self.instructions.clone(),
            None,
            Default::default(),
            quota_observation,
        )?;
        let id = bot
            .store
            .runtime_state
            .active_session(turn.chat_id.to_owned(), || new_id("connector-session"))
            .await?;
        ensure!(
            id.starts_with("connector-session-")
                && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "invalid saved connector session identity"
        );
        let container = manager.bot_dir(bot_id);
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
        let turn_resources = self.turn_resources.clone();
        let resources = turn_resources.resources_at(directory.join("resources"));
        let mut content = Vec::with_capacity(1 + 2 * turn.attachments.len());
        if !turn.text.is_empty() {
            content.push(ContextContent::Text {
                text: turn.text.to_owned().into(),
            });
        }
        let mut attachment_refs = std::collections::HashMap::new();
        for path in platform
            .download_attachments(&id, turn.message_id, turn.attachments, cancel)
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
        if self
            .session
            .resident
            .as_ref()
            .is_some_and(|resident| resident.agent.id() != id)
        {
            self.session.retire().await?;
        }
        let commands = self
            .session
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
            config,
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
                .config
                .resolve_thread_mcp_snapshot(
                    &crate::McpScope::Host,
                    &workspace,
                    &self.home,
                    None,
                    false,
                )
                .map_err(|error| anyhow::anyhow!("resolve connector MCP configuration: {error}"))?;
            if self.session.mcp.is_some() || !resolved.servers.is_empty() {
                use pl_tool::mcp::{McpAvailabilityKind, McpConnector, McpRuntime};
                let runtime = self
                    .session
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
                manager.clone(),
                Arc::downgrade(&turn_resources),
                &id,
                crate::studio::runtime::session_tools::ConnectorToolSource {
                    bot_id: bot_id.to_owned(),
                    resources: resources.clone(),
                    attachments: attachment_refs,
                },
            )?,
        );
        // 独立宿主经唯一统计服务绑定身份；不再把裸 CallsStore 当统计入口。
        if self.session.resident.is_none() {
            self.session.resident = Some(
                turn_resources
                    .open_isolated_session(
                        id,
                        directory,
                        turn.history_budget.clone(),
                        resources.clone(),
                        commands,
                    )
                    .await?,
            );
        }
        drop(turn_resources);
        let resident = self
            .session
            .resident
            .as_mut()
            .context("connector session was not installed")?;
        let ResidentSession { agent, files } = resident;
        if let Err(error) = native_turn::execute(
            agent,
            platform,
            &resources,
            NativeTurn {
                input_id: connector_operation(bot_id, turn.message_id, "turn"),
                content,
                model,
                tools,
                facts,
            },
            cancel,
            || {
                files
                    .try_recv()
                    .ok()
                    .map(|file| (file.call_id, file.receipt))
            },
        )
        .await
        {
            // The reply stream owns platform delivery after the turn starts. An ambiguous
            // card send must never be followed by a separate replacement message.
            tracing::warn!(%bot_id, %error, "connector native turn or reply failed");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    // The connector fixture now lives with the connector owner; see the unified test list.
    use crate::agent_host::current_file::CURRENT_FILE_NAME;
    use crate::connectors::test_support::Fixture;
    #[cfg(feature = "history-migration")]
    use crate::history::{HistoryDemand, HistoryEventKind, HistoryStore};
    use any_agent::thread::current::{RuntimeEpoch, ThreadCurrent};
    use anyhow::Result;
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

        let mut current = ThreadCurrent::new(id.into(), RuntimeEpoch::new());
        current.snapshot_revision = 7;
        let mut legacy = serde_json::to_value(current)?;
        legacy["schemaVersion"] = 3.into();
        let legacy = serde_json::to_vec(&legacy)?;
        tokio::fs::write(directory.join(CURRENT_FILE_NAME), &legacy).await?;

        let turn_resources = fixture.host.connector_resources_for_test();
        #[cfg(not(feature = "history-migration"))]
        let history_before = tokio::fs::read(&history_path).await?;
        let opened = turn_resources
            .open_isolated_session(
                id.into(),
                directory.clone(),
                Arc::new(std::sync::atomic::AtomicU64::new(0)),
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
            let crate::connectors::session::ResidentSession {
                agent: mut session,
                files,
            } = opened?;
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
            fixture
                .host
                .connector_resources_for_test()
                .ensure_open()
                .is_err(),
            "new Bot turn resources must not be available after shutdown"
        );
        Ok(())
    }
}
