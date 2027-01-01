use std::time::Duration;

use anyhow::Context as _;
use pl_provider_fixture::FixtureServer;

use super::*;
use crate::config::{ConfigPaths, ConfigStore};
use crate::session::ThreadAssemblyError;
use crate::studio::runtime::bot_archive_test_host::BotArchiveTestHost;
use crate::studio::runtime::discovery_fixture::{self, Probe};
use crate::studio::runtime::thread_service::test_support::options;
#[cfg(feature = "bot")]
use crate::{BotSecretUpdate, SaveBotRequest};

#[cfg(feature = "bot")]
const BOT_TOOL_IDS: [&str; 4] = [
    "list_bots",
    "list_bot_conversations",
    "read_bot_messages",
    "send_bot_message",
];
const REFRESH_TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn display_only_configuration_notifications_do_not_scan_threads() -> anyhow::Result<()> {
    use pl_model::model::CatalogModel;
    use pl_model::protocol::discovery::{ModelCatalogQueryError, ModelCatalogQueryResult};
    use std::sync::atomic::Ordering;

    let home = tempfile::tempdir()?;
    let provider = FixtureServer::start(Vec::new()).await?;
    let settings = discovery_fixture::configuration(&provider)?;
    let id = settings
        .models
        .accounts
        .first_key_value()
        .unwrap()
        .0
        .clone();
    ConfigStore::new(
        ConfigPaths::from_config_dir(home.path()),
        crate::config::test_config_environment(),
    )
    .save(&settings)?;
    let runtime = StudioRuntime::initialize_acp_cli(crate::StudioRuntimeOptions {
        host: crate::StudioHostKind::Cli,
        ..options(home.path())
    })
    .await?;
    let config = &runtime.config_runtime;
    let refresh = &runtime.tools.tool_refresh;
    let tools = config.subscribe_native_tools()?;
    let unrelated_model = config.subscribe_native_model(
        ModelKey {
            account_id: id.to_string(),
            model_id: "not-in-catalog".into(),
        },
        true,
    )?;
    let mut effective_model = config.subscribe_native_model(
        ModelKey {
            account_id: id.to_string(),
            model_id: "catalog-gate-model".into(),
        },
        true,
    )?;
    let scanned = || tokio::time::timeout(REFRESH_TIMEOUT, refresh.probe.scanned.notified());
    let generation = config.model_catalog_generation(&id)?;
    scanned().await?;
    config.update(config.read()?.revision, |desired| {
        let mut next = desired.clone();
        next.ui.follow_active_turn = !next.ui.follow_active_turn;
        Ok(next)
    })?;
    assert!(!tools.has_changed()?);
    assert!(!unrelated_model.has_changed()?);
    let scans = refresh.probe.scans.load(Ordering::Relaxed);
    let prepared = refresh.probe.prepared.load(Ordering::Relaxed);

    for _ in 0..100 {
        config.update(config.read()?.revision, |desired| {
            let mut next = desired.clone();
            next.ui.follow_active_turn = !next.ui.follow_active_turn;
            Ok(next)
        })?;
        assert!(!tools.has_changed()?);
        assert!(!unrelated_model.has_changed()?);
    }
    let probe = config
        .begin_model_catalog_probe(id.clone(), generation, "timeout".into())?
        .context("timeout probe")?;
    assert!(!tools.has_changed()?);
    assert!(!unrelated_model.has_changed()?);
    config.finish_model_catalog_probe(probe, Err(ModelCatalogQueryError::Timeout))?;
    assert!(!tools.has_changed()?);
    assert!(!unrelated_model.has_changed()?);
    assert_eq!(refresh.probe.scans.load(Ordering::Relaxed), scans);
    assert_eq!(refresh.probe.prepared.load(Ordering::Relaxed), prepared);

    let probe = config
        .begin_model_catalog_probe(id.clone(), generation, "success".into())?
        .context("effective catalog probe")?;
    assert!(!tools.has_changed()?);
    assert!(!unrelated_model.has_changed()?);
    let identity = probe.query.identity().to_owned();
    config.finish_model_catalog_probe(
        probe,
        Ok(ModelCatalogQueryResult::Updated {
            identity,
            etag: None,
            models: vec![CatalogModel::compatible("catalog-gate-model")],
        }),
    )?;
    assert!(!tools.has_changed()?);
    assert!(!unrelated_model.has_changed()?);
    tokio::time::timeout(REFRESH_TIMEOUT, effective_model.changed()).await??;
    assert_eq!(refresh.probe.scans.load(Ordering::Relaxed), scans);
    assert!(
        config.read()?.config.models.accounts[&id]
            .effective_catalog(None)?
            .iter()
            .any(|entry| entry.model.spec.metadata.model_id == "catalog-gate-model")
    );
    let scans = refresh.probe.scans.load(Ordering::Relaxed);
    let unchanged = config
        .begin_model_catalog_probe(id.clone(), generation, "unchanged".into())?
        .context("unchanged catalog probe")?;
    assert!(!tools.has_changed()?);
    assert!(!unrelated_model.has_changed()?);
    let identity = unchanged.query.identity().to_owned();
    config.finish_model_catalog_probe(
        unchanged,
        Ok(ModelCatalogQueryResult::NotModified {
            identity,
            etag: None,
        }),
    )?;
    assert!(!tools.has_changed()?);
    assert!(!unrelated_model.has_changed()?);
    assert_eq!(refresh.probe.scans.load(Ordering::Relaxed), scans);
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[test]
fn cancelled_or_superseded_catalog_refresh_does_not_settle_the_attempt() {
    let cases = [
        (
            "cancelled preparation",
            anyhow::Error::new(ThreadAssemblyError::from(ThreadError::Cancelled)),
            true,
        ),
        (
            "cancelled installation",
            anyhow::Error::new(std::sync::Arc::new(ThreadError::Cancelled)),
            true,
        ),
        (
            "superseded candidate",
            anyhow::Error::new(ThreadError::StaleRuntimeBundle),
            true,
        ),
        (
            "changed context",
            anyhow::Error::new(ThreadError::ContextConflict {
                expected: 1,
                actual: 2,
            }),
            true,
        ),
        (
            "invalidated workspace binding",
            anyhow::Error::new(ThreadAssemblyError::InvalidatedBinding(
                "project target disappeared".into(),
            )),
            false,
        ),
        (
            "untyped error with the same message",
            anyhow::anyhow!("request cancelled"),
            false,
        ),
    ];
    for (name, error, interrupted) in cases {
        assert_eq!(refresh_was_interrupted(&error), interrupted, "{name}");
    }
}

#[cfg(feature = "bot")]
#[tokio::test]
async fn bot_tool_catalog_tracks_project_authorization() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (runtime, mut provider) = discovery_host(&root.path().join("home")).await?;
    let result = async {
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime.create_thread(&project.id, "Catalog").await?;
        let thread = runtime.ensure_thread_owner(&root.id).await?;
        assert_bot_tools(&mut provider, &thread, false)
            .await
            .context("before authorization")?;

        for (revision, tools_enabled, phase) in [(0, true, "grant"), (1, false, "revoke")] {
            let base_revision = thread.snapshot().runtime_bundle.revision;
            let mut snapshots = thread.subscribe();
            save_fixture_bot(&runtime, &project.id, revision, tools_enabled).await?;

            let mut observed_revision = base_revision;
            let refresh = tokio::time::timeout(REFRESH_TIMEOUT, async {
                while let Some(snapshot) = snapshots.next().await {
                    if snapshot.runtime_bundle.revision <= observed_revision {
                        continue;
                    }
                    observed_revision = snapshot.runtime_bundle.revision;
                    let discovery = Probe::queue(&mut provider, &BOT_TOOL_IDS)
                        .run(&thread)
                        .await?;
                    if BOT_TOOL_IDS
                        .iter()
                        .all(|id| discovery.found(id) == tools_enabled)
                    {
                        return Ok(());
                    }
                }
                anyhow::bail!("Thread snapshot subscription closed")
            })
            .await;
            let phase_context = || {
                format!(
                    "Bot tool {phase} after bundle {base_revision} (observed {observed_revision})"
                )
            };
            refresh
                .with_context(phase_context)?
                .with_context(phase_context)?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let requests = provider.finish().await;
    result?;
    shutdown?;
    requests?;
    Ok(())
}

#[cfg(feature = "bot")]
#[tokio::test]
async fn catalog_refresh_retries_previous_inputs_after_another_bundle_installs()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (runtime, mut provider) = discovery_host(&root.path().join("home")).await?;
    let result = async {
        // Drive the worker with a fixed order while leaving normal thread operations live.
        runtime.tools.tool_refresh.stopping.cancel();
        background_task::finish(&runtime.tools.tool_refresh.task).await?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime.create_thread(&project.id, "Catalog").await?;
        let thread = runtime.ensure_thread_owner(&root.id).await?;
        let stopping = tokio_util::sync::CancellationToken::new();
        let mut attempted = None;

        for (save, tools_enabled) in [(None, false), (Some(0), true), (Some(1), false)] {
            if let Some(revision) = save {
                save_fixture_bot(&runtime, &project.id, revision, tools_enabled).await?;
            }
            let native = runtime.config_runtime.subscribe_native_tools()?;
            let (_retry_updates, retry) = watch::channel(0);
            let (_bot_updates, bot_config) = tokio::sync::watch::channel(0);
            let mut latest = SourceSubscriptions {
                native,
                model: None,
                retry,
                profiles: None,
                executor: None,
                members: None,
                mcp_authority: None,
                catalog: CatalogSources::default(),
                skills: None,
                bot_config: Some(bot_config),
            };
            let sources = latest.read_and_mark(Some((0, tools_enabled)), &None);
            let before = thread.snapshot().runtime_bundle.revision;
            // The grant can be installed and visible before the original worker stores its
            // settlement. Reproduce that cut by keeping the last remembered attempt as-is.
            let mut intervening_attempt = None;
            let cache = if tools_enabled {
                &mut intervening_attempt
            } else {
                &mut attempted
            };
            tokio::time::timeout(
                REFRESH_TIMEOUT,
                runtime
                    .refresh_worker()
                    .refresh_thread_catalog(&sources, cache, &root.id, &thread, &stopping, &latest),
            )
            .await?;
            anyhow::ensure!(
                thread.snapshot().runtime_bundle.revision > before,
                "catalog did not install after bundle {before} with tools_enabled={tools_enabled}",
            );
            assert_bot_tools(&mut provider, &thread, tools_enabled).await?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let requests = provider.finish().await;
    result?;
    shutdown?;
    requests?;
    Ok(())
}

#[tokio::test]
async fn same_route_catalog_candidate_carries_context_preparation() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let host = BotArchiveTestHost::new(&root.path().join("home")).await?;
    let runtime = &host.runtime;
    let result = async {
        runtime.tools.tool_refresh.stopping.cancel();
        background_task::finish(&runtime.tools.tool_refresh.task).await?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let record = runtime.create_thread(&project.id, "Catalog").await?;
        let thread = runtime.ensure_thread_owner(&record.id).await?;
        let snapshot = thread.snapshot();
        let configuration = NativeModelConfiguration::resolve(
            &runtime.config_runtime,
            &snapshot,
            runtime.store.location_resolver(&record.id),
            runtime.session_commands.thread_factory.thread_modes(),
            runtime
                .session_commands
                .thread_factory
                .instructions()
                .clone(),
            runtime
                .session_commands
                .thread_factory
                .checkpoint_history(&record.id),
            runtime.session_commands.thread_factory.account_usage(),
        )?;
        let identity = configuration.model.identity().to_owned();
        anyhow::ensure!(snapshot.model_available);
        anyhow::ensure!(
            snapshot.runtime_bundle.model_identity.as_deref() == Some(identity.as_str())
        );

        let session = runtime.require_session(&record.id)?;
        let resources = session.native_resources(&thread)?;
        let candidate = configuration
            .prepare_bundle(
                NativeBundleOwner {
                    id: &record.id,
                    session: &session,
                    factory: &runtime.session_commands.thread_factory,
                    config: &runtime.config_runtime,
                    thread: &thread,
                    snapshot: &snapshot,
                    bot_tools_enabled: Some(false),
                },
                tokio_util::sync::CancellationToken::new(),
                "same-route-catalog".into(),
                || true,
            )
            .await?;
        let carried_identity = candidate
            .model
            .as_ref()
            .map(|model| model.identity().to_owned());
        anyhow::ensure!(!candidate.wait_for_model_before_input);
        // A prompt may freeze the next turn while the catalog is being built.
        let key = crate::mode::MODE_EXTENSION;
        let record = &snapshot.extensions[key];
        let mut mode = crate::mode::decode_mode_snapshot(&record.payload)?;
        mode.frozen_turn_id = Some("next-turn".into());
        thread
            .mutate_extensions(vec![
                any_agent::thread::extensions::ExtensionMutation::Put {
                    id: key.into(),
                    expected_revision: Some(record.revision),
                    payload: crate::mode::encode_mode_snapshot(&mode)?,
                },
            ])
            .await?;
        let next = thread.snapshot();
        anyhow::ensure!(next.extensions[key].revision != record.revision);
        anyhow::ensure!(ThreadToolRevision::read(&snapshot) == ThreadToolRevision::read(&next));
        let installed = tokio::time::timeout(REFRESH_TIMEOUT, async {
            resources
                .candidates
                .stage_runtime_bundle(thread, candidate)
                .await?
                .installed()
                .await
                .map_err(anyhow::Error::new)
        })
        .await??;
        anyhow::ensure!(
            carried_identity.as_deref() == Some(identity.as_str()),
            "a same-route catalog candidate must forward the freshly prepared model policy"
        );
        anyhow::ensure!(
            installed.runtime_bundle.model_identity == snapshot.runtime_bundle.model_identity
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[cfg(feature = "bot")]
#[tokio::test]
async fn prepared_catalog_matches_the_bot_authorization_in_its_sources() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (runtime, mut provider) = discovery_host(&root.path().join("home")).await?;
    let result = async {
        runtime.tools.tool_refresh.stopping.cancel();
        background_task::finish(&runtime.tools.tool_refresh.task).await?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let record = runtime.create_thread(&project.id, "Catalog").await?;
        let thread = runtime.ensure_thread_owner(&record.id).await?;
        let stopping = tokio_util::sync::CancellationToken::new();
        let mut attempted = None;

        save_fixture_bot(&runtime, &project.id, 0, true).await?;

        for (authorized, revoke) in [(false, false), (true, false), (false, true)] {
            if revoke {
                save_fixture_bot(&runtime, &project.id, 1, false).await?;
            }
            let native = runtime.config_runtime.subscribe_native_tools()?;
            let (_retry_updates, retry) = watch::channel(0);
            let (_bot_updates, bot_config) = tokio::sync::watch::channel(0);
            let mut latest = SourceSubscriptions {
                native,
                model: None,
                retry,
                profiles: None,
                executor: None,
                members: None,
                mcp_authority: None,
                catalog: CatalogSources::default(),
                skills: None,
                bot_config: Some(bot_config),
            };
            let sources = latest.read_and_mark(Some((0, authorized)), &None);
            let before = thread.snapshot().runtime_bundle.revision;
            tokio::time::timeout(
                REFRESH_TIMEOUT,
                runtime.refresh_worker().refresh_thread_catalog(
                    &sources,
                    &mut attempted,
                    &record.id,
                    &thread,
                    &stopping,
                    &latest,
                ),
            )
            .await?;
            anyhow::ensure!(
                thread.snapshot().runtime_bundle.revision > before,
                "catalog did not install after bundle {before} with authorized={authorized}",
            );
            assert_bot_tools(&mut provider, &thread, authorized).await?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let requests = provider.finish().await;
    result?;
    shutdown?;
    requests?;
    Ok(())
}

#[cfg(feature = "bot")]
async fn save_fixture_bot(
    runtime: &StudioRuntime,
    workspace_id: &str,
    revision: u64,
    tools_enabled: bool,
) -> anyhow::Result<()> {
    runtime
        .bots()
        .save(SaveBotRequest {
            operation_id: format!("bot-tools-{revision}"),
            bot_id: Some("refresh-fixture".into()),
            expected_config_revision: revision,
            name: "Refresh fixture".into(),
            workspace_id: workspace_id.into(),
            app_id: "cli_refresh_fixture".into(),
            secret: BotSecretUpdate::Clear,
            enabled: false,
            tools_enabled,
            model_route: None,
        })
        .await?;
    Ok(())
}

async fn discovery_host(home: &std::path::Path) -> anyhow::Result<(StudioRuntime, FixtureServer)> {
    let provider = FixtureServer::start(Vec::new()).await?;
    let mut config = discovery_fixture::configuration(&provider)?;
    config.skills.enabled = false;
    ConfigStore::new(
        ConfigPaths::from_config_dir(home),
        crate::config::test_config_environment(),
    )
    .save(&config)?;
    Ok((StudioRuntime::initialize(options(home)).await?, provider))
}

#[cfg(feature = "bot")]
async fn assert_bot_tools(
    provider: &mut FixtureServer,
    thread: &AgentHost,
    authorized: bool,
) -> anyhow::Result<()> {
    let discovery = Probe::queue(provider, &BOT_TOOL_IDS).run(thread).await?;
    for id in BOT_TOOL_IDS {
        anyhow::ensure!(
            discovery.found(id) == authorized,
            "unexpected catalog authorization for {id}: {discovery:?}",
        );
    }
    Ok(())
}

#[cfg(feature = "bot")]
#[tokio::test]
async fn catalog_refresh_only_prepares_the_authorized_active_workspace() -> anyhow::Result<()> {
    use pl_studio_storage::studio_store::directory::{DirectoryDelta, SessionDirectoryUpsert};
    use std::sync::atomic::Ordering;

    let (history, active) = (4, 2);
    let root = tempfile::tempdir()?;
    let (runtime, provider) = discovery_host(&root.path().join("home")).await?;
    let result = async {
        let workspace = root.path().join("selected");
        let unrelated = root.path().join("unrelated");
        std::fs::create_dir(&workspace)?;
        std::fs::create_dir(&unrelated)?;
        let project = runtime.open_project(&workspace).await?;
        let other_project = runtime.open_project(&unrelated).await?;
        let mut history_delta = DirectoryDelta::default();
        for index in 0..history {
            let session_id = format!("cold-{index}");
            let (mut delta, _, _) = DirectoryDelta::register_session(SessionDirectoryUpsert {
                session_id,
                workspace_id: &project.id,
                title: "Cold catalog fixture",
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                workspace_path: workspace.to_string_lossy().into_owned(),
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            });
            history_delta
                .session_upserts
                .append(&mut delta.session_upserts);
            history_delta.agent_upserts.append(&mut delta.agent_upserts);
        }
        runtime
            .workspaces
            .directory_state
            .commit_directory(history_delta)
            .await?;
        assert!(
            runtime
                .session_commands
                .domain
                .table()
                .observed_threads()
                .is_empty()
        );

        let mut threads = Vec::new();
        for index in 0..active {
            let workspace_id = if index == 0 {
                &project.id
            } else {
                &other_project.id
            };
            let record = runtime
                .create_thread(workspace_id, "Active catalog fixture")
                .await?;
            threads.push(runtime.ensure_thread_owner(&record.id).await?);
        }
        for thread in &threads {
            wait_for_catalog_after(thread, 1).await?;
        }
        let revisions = threads
            .iter()
            .map(|thread| thread.snapshot().runtime_bundle.revision)
            .collect::<Vec<_>>();
        let before = runtime
            .tools
            .tool_refresh
            .probe
            .prepared
            .load(Ordering::Relaxed);
        save_fixture_bot(&runtime, &project.id, 0, true).await?;
        wait_for_catalog_after(&threads[0], revisions[0]).await?;
        let prepared = runtime
            .tools
            .tool_refresh
            .probe
            .prepared
            .load(Ordering::Relaxed)
            - before;
        assert_eq!(prepared, 1);
        for (thread, revision) in threads.iter().zip(revisions).skip(1) {
            assert_eq!(thread.snapshot().runtime_bundle.revision, revision);
        }
        assert_eq!(
            runtime
                .session_commands
                .domain
                .table()
                .observed_threads()
                .len(),
            active
        );
        assert_eq!(
            runtime
                .tools
                .tool_refresh
                .probe
                .scans
                .load(Ordering::Relaxed),
            active
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let requests = provider.finish().await;
    result?;
    shutdown?;
    requests?;
    Ok(())
}

async fn wait_for_catalog_after(thread: &AgentHost, initial: u64) -> anyhow::Result<()> {
    let mut snapshots = thread.subscribe();
    tokio::time::timeout(REFRESH_TIMEOUT, async {
        while let Some(snapshot) = snapshots.next().await {
            if snapshot.runtime_bundle.revision > initial {
                return Ok(());
            }
        }
        anyhow::bail!("thread closed during catalog refresh");
    })
    .await?
}

#[tokio::test]
async fn unused_account_does_not_supersede_a_prepared_native_catalog() -> anyhow::Result<()> {
    use pl_model::config::AccountId;
    use std::sync::atomic::Ordering;

    let root = tempfile::tempdir()?;
    let mut provider = FixtureServer::start(Vec::new()).await?;
    let mut settings = discovery_fixture::configuration(&provider)?;
    settings.skills.enabled = false;
    let (selected, model) = settings.models.accounts.first_key_value().unwrap();
    let selected = selected.clone();
    let other = AccountId::new("unreferenced-fixture")?;
    settings
        .models
        .accounts
        .insert(other.clone(), model.clone());
    let home = root.path().join("home");
    ConfigStore::new(
        ConfigPaths::from_config_dir(&home),
        crate::config::test_config_environment(),
    )
    .save(&settings)?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;

    let result = async {
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let record = runtime
            .create_thread(&project.id, "Native model scope")
            .await?;
        let thread = runtime.ensure_thread_owner(&record.id).await?;
        wait_for_catalog_after(&thread, 1).await?;

        let config = &runtime.config_runtime;
        let refresh = &runtime.tools.tool_refresh;
        let model = ModelKey {
            account_id: selected.to_string(),
            model_id: "standalone-model".into(),
        };
        let mut selected_signal = config.subscribe_native_model(model, true)?;
        let before = thread.snapshot().runtime_bundle.revision;
        let (ready, release) = refresh.probe.prepared_pause.arm(&record.id);
        runtime
            .session_commands
            .thread_factory
            .retry_tool_refresh(&record.id);
        tokio::time::timeout(REFRESH_TIMEOUT, ready).await??;
        let prepared = refresh.probe.prepared.load(Ordering::Relaxed);
        let edit = |account: &AccountId| {
            config.update(config.read()?.revision, |desired| {
                let mut next = desired.clone();
                let current = next.models.accounts.get_mut(account).unwrap();
                current
                    .http_headers
                    .get_or_insert_with(Default::default)
                    .insert("x-anywork-model-scope-test".into(), account.to_string());
                Ok(next)
            })
        };
        edit(&other)?;
        assert!(!selected_signal.has_changed()?);
        assert_eq!(thread.snapshot().runtime_bundle.revision, before);
        assert_eq!(refresh.probe.prepared.load(Ordering::Relaxed), prepared);
        release.send(()).unwrap();
        wait_for_catalog_after(&thread, before).await?;
        let installed = thread.snapshot().runtime_bundle.revision;
        assert_eq!(refresh.probe.prepared.load(Ordering::Relaxed), prepared);

        edit(&selected)?;
        tokio::time::timeout(REFRESH_TIMEOUT, selected_signal.changed()).await??;
        wait_for_catalog_after(&thread, installed).await?;
        assert_eq!(refresh.probe.prepared.load(Ordering::Relaxed), prepared + 1);

        for account in [&other, &selected] {
            let snapshot = thread.snapshot();
            let route =
                crate::studio::model_route::saved(&snapshot)?.context("saved native route")?;
            runtime
                .save_thread_model_route(
                    &record.id,
                    crate::SetThreadModelRouteRequest {
                        operation_id: format!("select-{account}"),
                        expected_model_route_revision: route.revision,
                        account_id: account.to_string(),
                        model_id: "standalone-model".into(),
                        effort: None,
                        service_tier: None,
                    },
                )
                .await?;
            wait_for_catalog_after(&thread, snapshot.runtime_bundle.revision).await?;
            if account == &other {
                Probe::queue(&mut provider, &["ask_user"])
                    .run(&thread)
                    .await?;
            }
        }
        // The account that produced the latest response is no longer a dependency.
        let key = model_dependency_key(&thread.snapshot())?.context("selected route")?;
        assert_eq!(key.account_id, selected.as_str());
        let selected_signal = config.subscribe_native_model(key, true)?;
        let prepared = refresh.probe.prepared.load(Ordering::Relaxed);
        let before = thread.snapshot().runtime_bundle.revision;
        config.update(config.read()?.revision, |desired| {
            let mut next = desired.clone();
            next.models.accounts.get_mut(&other).unwrap().http_headers = None;
            Ok(next)
        })?;
        assert!(!selected_signal.has_changed()?);
        runtime
            .session_commands
            .thread_factory
            .retry_tool_refresh(&record.id);
        wait_for_catalog_after(&thread, before).await?;
        assert_eq!(refresh.probe.prepared.load(Ordering::Relaxed), prepared + 1);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let requests = provider.finish().await;
    result?;
    shutdown?;
    requests?;
    Ok(())
}

#[tokio::test]
async fn independent_image_backend_replaces_native_tool_and_rejects_stale_candidate()
-> anyhow::Result<()> {
    use pl_model::{
        config::{AccountCapabilitySelection, AccountConfig, AccountId},
        model::{CatalogModel, ModelModality},
        protocol::{ImageGenerationCapabilities, ProtocolServiceCapabilities},
    };
    use std::sync::atomic::Ordering;

    let root = tempfile::tempdir()?;
    let (runtime, mut provider) = discovery_host(&root.path().join("home")).await?;
    let result = async {
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let record = runtime.create_thread(&project.id, "Image catalog").await?;
        let thread = runtime.ensure_thread_owner(&record.id).await?;
        wait_for_catalog_after(&thread, 1).await?;

        let config = &runtime.config_runtime;
        let refresh = &runtime.tools.tool_refresh;
        let image = AccountId::new("image-fixture")?;
        let unrelated = AccountId::new("unreferenced-fixture")?;
        let mut model = CatalogModel::compatible("gpt-image-fixture");
        model.spec.capabilities.output = vec![ModelModality::Image];
        let mut images = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::endpoint(Some(provider.base_url())),
            vec![model],
        );
        images.name = "Image fixture".into();
        images.bearer_token = Some("test-fixture".into());
        images.capabilities = AccountCapabilitySelection::Explicit(ProtocolServiceCapabilities {
            image_generation: Some(ImageGenerationCapabilities::openai_images()),
            ..Default::default()
        });
        let mut shared = config.subscribe_native_tools()?;
        assert!(
            !Probe::queue(
                &mut provider,
                &[pl_tool::image_generation::TOOL_IMAGE_GENERATION]
            )
            .run(&thread)
            .await?
            .found(pl_tool::image_generation::TOOL_IMAGE_GENERATION)
        );

        let before = thread.snapshot().runtime_bundle.revision;
        let (ready, release) = refresh.probe.prepared_pause.arm(&record.id);
        config.update(config.read()?.revision, |desired| {
            let mut next = desired.clone();
            next.models.accounts.insert(image.clone(), images.clone());
            Ok(next)
        })?;
        tokio::time::timeout(REFRESH_TIMEOUT, ready).await??;
        assert!(shared.has_changed()?);
        shared.borrow_and_update();
        let selected = config
            .read()?
            .config
            .models
            .image_generation_backend()?
            .backend
            .context("selected image backend")?;
        assert_eq!(selected.account_id, image);
        let prepared = refresh.probe.prepared.load(Ordering::Relaxed);

        config.update(config.read()?.revision, |desired| {
            let mut next = desired.clone();
            let mut account = next
                .models
                .accounts
                .values()
                .find(|account| account.bearer_token.as_deref() != Some("test-fixture"))
                .unwrap()
                .clone();
            account.name = "Unrelated image fixture".into();
            next.models.accounts.insert(unrelated.clone(), account);
            Ok(next)
        })?;
        assert!(!shared.has_changed()?);
        assert_eq!(refresh.probe.prepared.load(Ordering::Relaxed), prepared);

        config.update(config.read()?.revision, |desired| {
            let mut next = desired.clone();
            next.models.accounts.get_mut(&image).unwrap().base_url =
                format!("{}/replacement", provider.base_url());
            Ok(next)
        })?;
        assert!(shared.has_changed()?);
        shared.borrow_and_update();
        let replacement = config
            .read()?
            .config
            .models
            .image_generation_backend()?
            .backend
            .context("replacement image backend")?;
        assert_ne!(selected.endpoint, replacement.endpoint);
        release.send(()).unwrap();
        wait_for_catalog_after(&thread, before).await?;
        assert_eq!(thread.snapshot().runtime_bundle.revision, before + 1);
        assert_eq!(refresh.probe.prepared.load(Ordering::Relaxed), prepared + 1);
        assert!(
            Probe::queue(
                &mut provider,
                &[pl_tool::image_generation::TOOL_IMAGE_GENERATION]
            )
            .run(&thread)
            .await?
            .found(pl_tool::image_generation::TOOL_IMAGE_GENERATION)
        );

        let before = thread.snapshot().runtime_bundle.revision;
        config.update(config.read()?.revision, |desired| {
            let mut next = desired.clone();
            next.models
                .accounts
                .get_mut(&image)
                .unwrap()
                .set_model_enabled("gpt-image-fixture", false)?;
            Ok(next)
        })?;
        assert!(shared.has_changed()?);
        wait_for_catalog_after(&thread, before).await?;
        assert!(
            !Probe::queue(
                &mut provider,
                &[pl_tool::image_generation::TOOL_IMAGE_GENERATION]
            )
            .run(&thread)
            .await?
            .found(pl_tool::image_generation::TOOL_IMAGE_GENERATION)
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let requests = provider.finish().await;
    result?;
    shutdown?;
    requests?;
    Ok(())
}

#[tokio::test]
async fn independent_search_backend_only_invalidates_the_primary_model_tools() -> anyhow::Result<()>
{
    use pl_model::config::{AccountCapabilitySelection, AccountConfig, AccountId};
    use pl_model::model::CatalogModel;
    use std::sync::atomic::Ordering;

    let root = tempfile::tempdir()?;
    let (runtime, mut provider) = discovery_host(&root.path().join("home")).await?;
    let result = async {
        let config = &runtime.config_runtime;
        let text_account = AccountId::new("text-only-fixture")?;
        let unused_account = AccountId::new("unused-fixture")?;
        let mut text_model = CatalogModel::compatible("text-only-model");
        text_model.spec.capabilities.tools.function_calling = false;
        let text_provider = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Text fixture",
                provider.base_url(),
            ),
            vec![text_model],
        );
        let mut unused_provider = text_provider.clone();
        unused_provider.name = "Unused text fixture".into();
        config.update(config.read()?.revision, |desired| {
            let mut next = desired.clone();
            next.models
                .accounts
                .insert(text_account.clone(), text_provider.clone());
            next.models
                .accounts
                .insert(unused_account.clone(), unused_provider.clone());
            Ok(next)
        })?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let record = runtime.create_thread(&project.id, "Search catalog").await?;
        let thread = runtime.ensure_thread_owner(&record.id).await?;
        wait_for_catalog_after(&thread, 1).await?;
        let text_record = runtime.create_thread(&project.id, "Text catalog").await?;
        let text_thread = runtime.ensure_thread_owner(&text_record.id).await?;
        wait_for_catalog_after(&text_thread, 1).await?;
        let text_snapshot = text_thread.snapshot();
        let text_route =
            crate::studio::model_route::saved(&text_snapshot)?.context("saved native route")?;
        runtime
            .save_thread_model_route(
                &text_record.id,
                crate::SetThreadModelRouteRequest {
                    operation_id: "select-text-only".into(),
                    expected_model_route_revision: text_route.revision,
                    account_id: text_account.to_string(),
                    model_id: "text-only-model".into(),
                    effort: None,
                    service_tier: None,
                },
            )
            .await?;
        wait_for_catalog_after(&text_thread, text_snapshot.runtime_bundle.revision).await?;
        let text_snapshot = text_thread.snapshot();
        let text_key = model_dependency_key(&text_snapshot)?.context("text-only primary model")?;
        assert_eq!(text_key.account_id, text_account.as_str());
        let text_primary = config.subscribe_native_model(text_key, true)?;
        let key = model_dependency_key(&thread.snapshot())?.context("primary model")?;
        let mut primary = config.subscribe_native_model(key.clone(), true)?;
        let replay = config.subscribe_native_model(key, false)?;
        let shared = config.subscribe_native_tools()?;
        // Check the cross-owner contract: only an affected worker learns about the edit
        // and rebuilds its tools. Exact planner invocation counts are Config-private.
        let prepared_before = runtime
            .tools
            .tool_refresh
            .probe
            .prepared
            .load(Ordering::Relaxed);
        config.update(config.read()?.revision, |desired| {
            let mut next = desired.clone();
            next.models
                .accounts
                .get_mut(&unused_account)
                .unwrap()
                .http_headers
                .get_or_insert_with(Default::default)
                .insert("x-anywork-unused-account-test".into(), "changed".into());
            Ok(next)
        })?;
        assert_eq!(
            runtime
                .tools
                .tool_refresh
                .probe
                .prepared
                .load(Ordering::Relaxed),
            prepared_before
        );
        assert!(!primary.has_changed()?);
        assert!(!text_primary.has_changed()?);
        assert!(!replay.has_changed()?);
        assert!(!shared.has_changed()?);
        let id = AccountId::new("independent-search-fixture")?;
        let mut search = AccountConfig::deepseek_template();
        search.name = "Independent search fixture".into();
        search.base_url = provider.base_url();
        search.bearer_token = Some("search-fixture".into());
        let mut capabilities = search.service_capabilities()?;
        capabilities.web_search.standalone =
            Some(pl_model::protocol::providers::deepseek::SEARCH_DIALECT);
        search.capabilities = AccountCapabilitySelection::Explicit(capabilities);

        let tool = pl_tool::search::TOOL_DEEPSEEK_WEB_SEARCH;
        assert!(
            !Probe::queue(&mut provider, &[tool])
                .run(&thread)
                .await?
                .found(tool)
        );
        let mut replacement = search.clone();
        replacement.base_url = format!("{}/replacement", provider.base_url());
        for backend in [Some(search), Some(replacement), None] {
            let before = thread.snapshot().runtime_bundle.revision;
            let prepared_before = runtime
                .tools
                .tool_refresh
                .probe
                .prepared
                .load(Ordering::Relaxed);
            config.update(config.read()?.revision, |desired| {
                let mut next = desired.clone();
                if let Some(backend) = &backend {
                    next.models.accounts.insert(id.clone(), backend.clone());
                } else {
                    next.models.accounts.remove(&id);
                }
                Ok(next)
            })?;
            tokio::time::timeout(REFRESH_TIMEOUT, primary.changed())
                .await
                .context("search-capable primary receives the new backend")??;
            assert!(!text_primary.has_changed()?);
            assert!(!replay.has_changed()?);
            assert!(!shared.has_changed()?);
            wait_for_catalog_after(&thread, before).await?;
            assert_eq!(
                runtime
                    .tools
                    .tool_refresh
                    .probe
                    .prepared
                    .load(Ordering::Relaxed),
                prepared_before + 1
            );
            assert_eq!(
                text_thread.snapshot().runtime_bundle.revision,
                text_snapshot.runtime_bundle.revision
            );
            assert_eq!(
                Probe::queue(&mut provider, &[tool])
                    .run(&thread)
                    .await?
                    .found(tool),
                backend.is_some()
            );
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let requests = provider.finish().await;
    result?;
    shutdown?;
    requests?;
    Ok(())
}

#[test]
fn refresh_model_dependencies_ignore_all_history_appends() {
    use any_agent::context::{ContextContent, ContextRecord, ContextSource, OpaquePayload};

    let mut snapshot = ThreadSnapshot::default();
    let result = ContextRecord {
        id: "result".into(),
        turn_id: None,
        source: ContextSource::ToolResult {
            call_id: "call".into(),
            tool_id: "api".into(),
        },
        content: vec![ContextContent::Text { text: "ok".into() }],
        tool_data: Default::default(),
        tool_calls: Vec::new(),
    };
    let before = ModelInputs::read(&snapshot);
    snapshot.context.records.push(result.clone());
    let mut appended = ModelInputs::read(&snapshot);
    assert!(appended == before);
    appended.route = Some(3);
    assert!(appended != before);
    appended.route = None;
    appended.profile = Some(2);
    assert!(appended != before);

    snapshot.context.records.push(ContextRecord {
        id: "assistant".into(),
        source: ContextSource::Assistant,
        ..result.clone()
    });
    assert!(ModelInputs::read(&snapshot) == before);
    let assistant = ModelInputs::read(&snapshot);
    snapshot.context.records.push(ContextRecord {
        id: "opaque".into(),
        content: vec![ContextContent::Opaque {
            payload: OpaquePayload::text("checkpoint"),
        }],
        ..result
    });
    assert!(ModelInputs::read(&snapshot) == assistant);
}
