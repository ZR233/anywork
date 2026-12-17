use super::*;
use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::{
        HistoryExport, ThreadEffectBatch, ThreadSnapshot, TurnOutcome, TurnRecord, TurnState,
        current::RuntimeEpoch,
        input::{InputChange, InputRecord, InputState, ThreadInput},
    },
};
use pl_studio_session::thread_projection::PreparedEffect;
use pl_studio_storage::thread_writer::PreparedHistoryFacts;
use std::time::Duration;

pub(crate) fn ticket(thread_id: &str, sequence: u64) -> Arc<HistoryExport> {
    Arc::new(HistoryExport::new(
        Arc::new(ThreadEffectBatch {
            thread_id: thread_id.to_owned(),
            sequence,
            committed_at: 1,
            ..Default::default()
        }),
        ThreadSnapshot {
            commit_sequence: sequence,
            ..Default::default()
        },
        None,
    ))
}

pub(super) fn test_thread(thread_id: &str) -> crate::Thread {
    let mut thread = crate::Thread::placeholder(thread_id);
    thread.workspace_id = "project-test".into();
    thread.agent_path = thread_id.to_owned();
    thread.root_thread_id = thread_id.to_owned();
    thread
}

pub(crate) async fn register_test_thread(
    store: &StudioStore,
    thread: &crate::Thread,
) -> Result<()> {
    let mut delta = pl_studio_storage::studio_store::directory::DirectoryDelta::upsert_project(
        pl_studio_storage::studio_store::directory::ProjectDirectoryRecord {
            id: thread.workspace_id.clone(),
            kind: crate::WorkspaceKind::Project,
            name: "Test".into(),
            path: "/tmp/project-test".into(),
            ssh_alias: None,
            created_at: 1,
            updated_at: 1,
            last_opened_at: None,
            closed: false,
        },
    );
    let (session, agent) = crate::studio::records::directory_facts_from_thread(thread);
    if let Some(session) = session {
        delta.session_upserts = vec![session];
    }
    delta.agent_upserts = vec![agent];
    store.product().persist_directory_summaries(&delta).await
}

pub(crate) struct CloseFactoryFixture {
    pub(crate) factory: crate::studio::StudioThreadFactory,
    pub(in crate::studio) writer: pl_studio_storage::write_behind::ThreadWriteBehindWriter,
    pub(crate) config: crate::config::ConfigRuntime,
    pub(crate) events: crate::studio::StudioDirectoryState,
    store: StudioStore,
    worktrees: crate::studio::worktree::worktree_lease::WorktreeLeaseOwner,
}

impl CloseFactoryFixture {
    pub(crate) fn local_workspace_identity(
        &self,
        root: &std::path::Path,
    ) -> Result<crate::studio::worktree::worktree_lease::WorkspaceIdentity> {
        use crate::studio::worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity};
        WorkspaceIdentity::canonical(
            WorkspaceEndpoint::Local,
            dunce::canonicalize(root)?.to_string_lossy().into_owned(),
        )
    }

    pub(crate) async fn unpublished_workspace(
        &self,
        id: &str,
        root: &std::path::Path,
    ) -> Result<crate::session::WorkspacePreparationOwner> {
        use crate::studio::worktree::worktree_lease::WorkspaceEndpoint;
        let usage = self
            .worktrees
            .reserve_workspace(id, WorkspaceEndpoint::Local)?;
        let identity = self.local_workspace_identity(root)?;
        self.worktrees.assign_workspace(&usage, identity.clone())?;
        self.store.bind_workspace_identity(id, &identity).await?;
        self.worktrees.preserve_workspace_resources(id, identity);
        let files = root.join(pl_tool::workspace::SessionFiles::new(id).root());
        tokio::fs::create_dir_all(files.join("scratch")).await?;
        tokio::fs::write(files.join("scratch/prepared"), b"unpublished owned file").await?;
        let preparation = crate::session::child_resources::new_workspace_preparation();
        preparation.retain(&usage);
        Ok(preparation)
    }

    pub(crate) fn workspace_is_busy(&self, id: &str) -> bool {
        self.worktrees.ensure_thread_workspace_idle(id).is_err()
    }

    pub(crate) async fn install(&self, owner: &crate::session::SessionRuntime) -> Result<()> {
        let calls = pl_studio_statistics::ledger::calls::CallsStore::open(
            &self.store.product().paths().calls_database(),
        )
        .await?;
        let statistics = crate::studio::runtime::statistics::new_statistics_service(
            calls,
            self.events.clone(),
            "close-fault-fixture".into(),
        );
        owner.set_agent_services(
            self.config.clone(),
            self.store.clone(),
            self.events.clone(),
            self.factory.clone(),
            statistics,
            crate::studio::StudioRecoveryRegistry::new(),
        )?;
        Ok(())
    }

    pub(crate) async fn shutdown(&self) -> Result<()> {
        self.writer.shutdown().await?;
        Ok(())
    }
}

pub(crate) fn close_factory(store: &StudioStore) -> Result<CloseFactoryFixture> {
    use crate::studio::thread_factory::{StudioThreadFactory, StudioThreadServices};
    use pl_model::config::{AccountConfig, AccountId};
    use pl_model::model::ModelDefinition;
    let writer =
        pl_studio_storage::write_behind::ThreadWriteBehindWriter::new(store.product().clone());
    let events = crate::studio::StudioDirectoryState::new(store.clone(), writer.clone());
    let thread_modes = crate::mode::ThreadModeManager::default();
    let mode_registry = crate::config::test_thread_mode_registry(thread_modes.clone());
    let config_paths = crate::config::ConfigPaths::from_config_dir(
        store.product().paths().home().join("isolated-test-config"),
    );
    let config_store =
        crate::config::ConfigStore::new(config_paths, crate::config::test_config_environment());
    // Archive/session fixtures execute through the real route resolver. Declare
    // the synthetic account they embed so those tests do not depend on the
    // machine's user configuration.
    let mut desired = crate::config::StudioConfig::default_config()?;
    let account_id = AccountId::new("archive-fixture")?;
    let mut account = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint(
            "Archive fixture",
            "http://127.0.0.1:0",
        ),
        vec![ModelDefinition::compatible("archive-fixture")],
    );
    account.bearer_token = Some("archive-fixture-token".into());
    desired.models.accounts.insert(account_id, account);
    config_store.save(&desired)?;
    let config =
        crate::config::ConfigRuntime::initialize_current_for_test(config_store, mode_registry)?;
    let source = crate::worker_assets::RemoteHelperSource::External;
    #[cfg(feature = "bot")]
    let bots = pl_studio_connectors::manager::ConnectorManager::new(
        crate::connectors::connector_assembly(store.product().paths(), &config),
    )?;
    let worktrees =
        crate::studio::worktree::worktree_lease::WorktreeLeaseOwner::new(writer.clone());
    let factory = StudioThreadFactory::new(StudioThreadServices {
        store: store.clone(),
        worktrees: worktrees.clone(),
        recovery: crate::studio::StudioRecoveryRegistry::new(),
        directory_state: events.clone(),
        config_runtime: config.clone(),
        instructions: crate::config::test_instructions(),
        builtin_agents: crate::config::test_builtin_agents(),
        mcp_connector: pl_tool::mcp::McpConnector::default(),
        lsp_runtime: pl_lsp::runtime::LspRuntimeRegistry::new(),
        local_executor: pl_remote_helper::Executor::local()?,
        skills: crate::studio::runtime::SkillCatalogRuntime::new(
            store.product().paths().home().join("isolated-test-skills"),
            pl_remote_helper::Executor::local()?,
            Default::default(),
        ),
        thread_modes,
        ssh_manager: Arc::new(crate::worker_assets::ssh_manager(&source)),
        #[cfg(feature = "bot")]
        bot_tools: Some(Arc::new(bots)),
        #[cfg(not(feature = "bot"))]
        bot_tools: None,
        run_export: None,
        non_interactive: false,
    });
    Ok(CloseFactoryFixture {
        factory,
        writer,
        config,
        events,
        store: store.clone(),
        worktrees,
    })
}

pub(crate) fn spawn_live_projection_for_thread(
    store: StudioStore,
    id: &str,
) -> tokio::task::JoinHandle<()> {
    let catalog = store.product().catalog();
    let agent = catalog.get_agent(id).expect("registered projection agent");
    let session = catalog
        .get_session(&agent.session_id)
        .expect("registered projection session");
    let thread = crate::studio::records::thread_projection(&session, &agent, |id| {
        catalog.get_agent(id).map(|agent| agent.thread_id)
    })
    .expect("Native projection");
    spawn_projection(store, thread)
}

fn spawn_projection(store: StudioStore, thread: crate::Thread) -> tokio::task::JoinHandle<()> {
    let channel = store
        .product()
        .thread_persistence()
        .history_channel(&thread.id);
    tokio::spawn(async move {
        let mut projection = pl_studio_session::thread_projection::LiveProjection::new();
        projection
            .bind_execution(
                channel.order_index(),
                RuntimeEpoch::new(),
                store
                    .history(&thread.id)
                    .await
                    .expect("history owner")
                    .database_id()
                    .to_owned(),
            )
            .expect("one projection binding");
        let mut failed = std::collections::BTreeSet::new();
        let mut updates = channel.subscribe();
        loop {
            if channel.is_stopping() {
                return;
            }
            if let Some(write) = channel.next_unprojected() {
                let sequence = write.effect.sequence;
                if failed.contains(&sequence) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    continue;
                }
                match projection.prepare_committed((&thread).into(), &write.effect, &write.state) {
                    Ok(prepared) => {
                        if let Err(error) =
                            channel.accept_prepared(&write, prepared.history.clone())
                        {
                            failed.insert(sequence);
                            channel.fail_projection(
                                sequence,
                                format!("fixture History handoff failed: {error:#}"),
                            );
                        }
                    }
                    Err(error) => {
                        failed.insert(sequence);
                        channel.fail_projection(sequence, error.to_string());
                    }
                }
                continue;
            }
            tokio::select! {
                changed = updates.changed() => if changed.is_err() { return; },
                () = channel.stopping() => return,
            }
        }
    })
}

async fn saved_current(
    store: &StudioStore,
    thread: &crate::Thread,
) -> Result<Option<any_agent::thread::current::ThreadCurrent>> {
    let paths = store.product().registered_session_paths(&thread.id)?;
    store
        .state_for(paths.workspace_id(), &thread.id)?
        .load_current()
        .await
}

pub(super) async fn live_projection(
    store: &StudioStore,
    thread: &crate::Thread,
    sink: &ThreadStorageSink,
) -> Result<pl_studio_session::thread_projection::LiveProjection> {
    let current = saved_current(store, thread).await?;
    let epoch = match current {
        Some(current) => current.saved_runtime_epoch,
        None => RuntimeEpoch::new(),
    };
    let mut projection = pl_studio_session::thread_projection::LiveProjection::new();
    projection.bind_execution(
        sink.channel().order_index(),
        epoch,
        store
            .history(sink.thread_id())
            .await?
            .database_id()
            .to_owned(),
    )?;
    Ok(projection)
}

pub(crate) async fn save_terminal_report(
    store: &StudioStore,
    thread: &crate::Thread,
    message: any_agent::thread::inbox::ThreadMessage,
) -> Result<()> {
    save_terminal_report_with_finish(store, thread, message, None).await
}

pub(crate) async fn save_terminal_report_with_finish(
    store: &StudioStore,
    thread: &crate::Thread,
    message: any_agent::thread::inbox::ThreadMessage,
    finish: Option<Arc<pl_tool::finish_turn::SavedFinishTurn>>,
) -> Result<()> {
    let (sink, terminal, handed) = stage_terminal_report(store, thread, message, finish).await?;
    let sequence = terminal.effect.sequence;
    sink.admit_export(&thread.id, terminal.clone())?;
    sink.channel().accept_prepared(&terminal, handed)?;
    sink.channel()
        .await_handoff_durable(&thread.id, sequence)
        .await?;
    sink.channel().stop_and_join().await
}

pub(crate) async fn save_terminal_report_with_run_id(
    store: &StudioStore,
    thread: &crate::Thread,
    message: any_agent::thread::inbox::ThreadMessage,
    run_id: RuntimeEpoch,
) -> Result<()> {
    let (sink, terminal, handed) =
        stage_terminal_report_with_run_id(store, thread, message, None, Some(run_id)).await?;
    let sequence = terminal.effect.sequence;
    sink.admit_export(&thread.id, terminal.clone())?;
    sink.channel().accept_prepared(&terminal, handed)?;
    sink.channel()
        .await_handoff_durable(&thread.id, sequence)
        .await?;
    sink.channel().stop_and_join().await
}

/// Freeze a real writer batch without admitting its prepared handoff yet.
pub(in crate::studio) async fn stage_terminal_report(
    store: &StudioStore,
    thread: &crate::Thread,
    message: any_agent::thread::inbox::ThreadMessage,
    finish: Option<Arc<pl_tool::finish_turn::SavedFinishTurn>>,
) -> Result<(
    ThreadStorageSink,
    Arc<HistoryExport>,
    Arc<PreparedHistoryFacts>,
)> {
    stage_terminal_report_with_run_id(store, thread, message, finish, None).await
}

pub(in crate::studio) async fn stage_terminal_report_with_run_id(
    store: &StudioStore,
    thread: &crate::Thread,
    message: any_agent::thread::inbox::ThreadMessage,
    finish: Option<Arc<pl_tool::finish_turn::SavedFinishTurn>>,
    run_id: Option<RuntimeEpoch>,
) -> Result<(
    ThreadStorageSink,
    Arc<HistoryExport>,
    Arc<PreparedHistoryFacts>,
)> {
    let saved = saved_current(store, thread).await?;
    // This is a new History producer incarnation. Its handoff sequence starts at one;
    // an independent Current revision cannot seed History admission or durability.
    let sequence = 1;
    let mut snapshot = saved
        .as_ref()
        .map_or_else(ThreadSnapshot::default, |current| {
            current.state.to_paused_snapshot()
        });
    snapshot.commit_sequence = sequence;
    let turn = TurnRecord {
        turn_id: run_id
            .map(|_| format!("terminal-report:{}", message.id))
            .unwrap_or_else(|| "original-terminal-turn".into()),
        input_id: None,
        state: TurnState::Finished(TurnOutcome::Completed),
        model_steps: 0,
        elapsed_ms: None,
    };
    snapshot.lifecycle = any_agent::thread::ThreadLifecycle::Closed;
    snapshot.turns = Arc::from([turn.clone()]);
    let terminal = Arc::new(HistoryExport::new(
        Arc::new(ThreadEffectBatch {
            thread_id: thread.id.clone(),
            sequence,
            committed_at: 1,
            turn: Some(turn),
            ..Default::default()
        }),
        snapshot,
        None,
    ));
    let sink = ThreadStorageSink::new(store.clone(), thread.clone()).await?;
    let mut projection = pl_studio_session::thread_projection::LiveProjection::new();
    projection.bind_execution(
        sink.channel().order_index(),
        run_id.unwrap_or_default(),
        store.history(&thread.id).await?.database_id().to_owned(),
    )?;
    let prepared =
        projection.prepare_committed(thread.into(), &terminal.effect, &terminal.state)?;
    let mut handed = (*prepared.history).clone();
    handed.parent_report = Some(Arc::new(message));
    handed.parent_finish = finish;
    let handed = Arc::new(handed);
    Ok((sink, terminal, handed))
}

pub(crate) fn visible_input_ticket(
    thread_id: &str,
    sequence: u64,
    input_id: &str,
) -> Result<Arc<HistoryExport>> {
    let mut write = (*ticket(thread_id, sequence)).clone();
    let input = InputRecord {
        accepted_sequence: sequence,
        input: ThreadInput {
            purpose: any_agent::thread::input::InputPurpose::Message,
            id: input_id.to_owned(),
            payload: OpaquePayload::new(
                "pl.studio.prompt",
                1,
                serde_json::json!({
                    "text": "hello",
                    "presentation": "visible",
                    "attachments": [],
                })
                .to_string(),
            )?,
            context: vec![ContextContent::Text {
                text: "hello".into(),
            }],
        },
        ordinal: sequence,
        revision: sequence,
        state: InputState::Consumed {
            turn_id: "visible-turn".into(),
            attempt_id: "attempt".into(),
        },
    };
    write.state.inputs = Arc::from([input.clone()]);
    Arc::make_mut(&mut write.effect).inputs = Arc::from([InputChange::Accepted(input)]);
    Ok(Arc::new(write))
}

pub(super) struct Fixture {
    _temp: tempfile::TempDir,
    pub(super) store: StudioStore,
    pub(super) sink: ThreadStorageSink,
    pub(super) thread: crate::Thread,
    pub(super) projection: pl_studio_session::thread_projection::LiveProjection,
}

impl Fixture {
    pub(super) async fn new(id: &str) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        register_test_thread(&store, &test_thread(id)).await?;
        let thread = test_thread(id);
        let sink = ThreadStorageSink::new(store.clone(), thread.clone()).await?;
        let projection = live_projection(&store, &thread, &sink).await?;
        Ok(Self {
            _temp: temp,
            store,
            sink,
            thread,
            projection,
        })
    }

    pub(super) async fn handoff(
        &mut self,
        write: &Arc<HistoryExport>,
    ) -> Result<Arc<PreparedEffect>> {
        self.sink
            .admit_export(self.sink.thread_id(), write.clone())?;
        self.project(write)
    }

    pub(super) fn project(&mut self, write: &Arc<HistoryExport>) -> Result<Arc<PreparedEffect>> {
        let prepared = self.projection.prepare_committed(
            (&self.thread).into(),
            &write.effect,
            &write.state,
        )?;
        self.sink
            .channel()
            .accept_prepared(write, prepared.history.clone())?;
        Ok(prepared)
    }

    pub(super) async fn finish(&self, sequence: u64) -> Result<()> {
        self.sink
            .channel()
            .await_handoff_durable(self.sink.thread_id(), sequence)
            .await?;
        self.sink.channel().stop_and_join().await
    }
}
