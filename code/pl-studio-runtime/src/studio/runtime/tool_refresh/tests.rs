use std::time::Duration;

use anyhow::Context as _;
use pl_provider_fixture::FixtureServer;

use super::*;
use crate::config::{ConfigPaths, ConfigStore};
use crate::studio::bot_archive_test_host::BotArchiveTestHost;
use crate::studio::runtime::discovery_fixture::{self, Probe};
use crate::studio::runtime::thread_service::test_support::options;
use crate::thread_assembler::ThreadAssemblyError;
use crate::{BotSecretUpdate, SaveBotRequest};

const BOT_TOOL_IDS: [&str; 4] = [
    "list_bots",
    "list_bot_conversations",
    "read_bot_messages",
    "send_bot_message",
];
const REFRESH_TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn display_only_configuration_notifications_do_not_scan_threads() -> anyhow::Result<()> {
    use pl_model::model::ModelDefinition;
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
    ConfigStore::new(ConfigPaths::from_config_dir(home.path())).save(&settings)?;
    let runtime = StudioRuntime::initialize_acp_cli(crate::StudioRuntimeOptions {
        host: crate::StudioHostKind::Cli,
        ..options(home.path())
    })
    .await?;
    let config = &runtime.config_runtime;
    let refresh = &runtime.tool_refresh;
    let checked =
        || tokio::time::timeout(REFRESH_TIMEOUT, refresh.configuration_checked.notified());
    let scanned = || tokio::time::timeout(REFRESH_TIMEOUT, refresh.scanned.notified());
    let generation = config.model_catalog_generation(&id)?;
    scanned().await?;
    config.update(config.read()?.revision, |desired| {
        let mut next = desired.clone();
        next.ui.follow_active_turn = !next.ui.follow_active_turn;
        Ok(next)
    })?;
    checked().await?;
    let scans = refresh.scans.load(Ordering::Relaxed);
    let prepared = refresh.prepared.load(Ordering::Relaxed);

    for _ in 0..100 {
        config.update(config.read()?.revision, |desired| {
            let mut next = desired.clone();
            next.ui.follow_active_turn = !next.ui.follow_active_turn;
            Ok(next)
        })?;
        checked().await?;
    }
    let probe = config
        .begin_model_catalog_probe(id.clone(), generation, "timeout".into())?
        .context("timeout probe")?;
    checked().await?;
    config.finish_model_catalog_probe(probe, Err(ModelCatalogQueryError::Timeout))?;
    checked().await?;
    assert_eq!(refresh.scans.load(Ordering::Relaxed), scans);
    assert_eq!(refresh.prepared.load(Ordering::Relaxed), prepared);

    let probe = config
        .begin_model_catalog_probe(id.clone(), generation, "success".into())?
        .context("effective catalog probe")?;
    checked().await?;
    let identity = probe.query.identity().to_owned();
    config.finish_model_catalog_probe(
        probe,
        Ok(ModelCatalogQueryResult::Updated {
            identity,
            etag: None,
            models: vec![ModelDefinition::compatible("catalog-gate-model")],
        }),
    )?;
    checked().await?;
    scanned().await?;
    assert_eq!(refresh.scans.load(Ordering::Relaxed), scans);
    assert!(
        config.read()?.config.models.accounts[&id]
            .effective_catalog(None)?
            .iter()
            .any(|entry| entry.model.base.slug == "catalog-gate-model")
    );
    let scans = refresh.scans.load(Ordering::Relaxed);
    let unchanged = config
        .begin_model_catalog_probe(id.clone(), generation, "unchanged".into())?
        .context("unchanged catalog probe")?;
    checked().await?;
    let identity = unchanged.query.identity().to_owned();
    config.finish_model_catalog_probe(
        unchanged,
        Ok(ModelCatalogQueryResult::NotModified {
            identity,
            etag: None,
        }),
    )?;
    checked().await?;
    assert_eq!(refresh.scans.load(Ordering::Relaxed), scans);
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

#[tokio::test]
async fn catalog_refresh_retries_previous_inputs_after_another_bundle_installs()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (runtime, mut provider) = discovery_host(&root.path().join("home")).await?;
    let result = async {
        // Drive the worker with a fixed order while leaving normal thread operations live.
        runtime.tool_refresh.stopping.cancel();
        background_task::finish(&runtime.tool_refresh.task).await?;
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
            let (_native_updates, native) =
                watch::channel(runtime.config_runtime.native_runtime_revision().ok());
            let (_retry_updates, retry) = watch::channel(0);
            let (_bot_updates, bot_config) = tokio::sync::watch::channel(0);
            let mut latest = SourceSubscriptions {
                native,
                retry,
                profiles: None,
                executor: None,
                members: None,
                mcp_authority: None,
                mcp_catalog: None,
                skills: None,
                lsp: None,
                bot_config: Some(bot_config),
            };
            let sources = latest.read_and_mark(Some((0, tools_enabled)));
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
        runtime.tool_refresh.stopping.cancel();
        background_task::finish(&runtime.tool_refresh.task).await?;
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
                    factory: &runtime.thread_factory,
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

#[tokio::test]
async fn prepared_catalog_matches_the_bot_authorization_in_its_sources() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (runtime, mut provider) = discovery_host(&root.path().join("home")).await?;
    let result = async {
        runtime.tool_refresh.stopping.cancel();
        background_task::finish(&runtime.tool_refresh.task).await?;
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
            let (_native_updates, native) =
                watch::channel(runtime.config_runtime.native_runtime_revision().ok());
            let (_retry_updates, retry) = watch::channel(0);
            let (_bot_updates, bot_config) = tokio::sync::watch::channel(0);
            let mut latest = SourceSubscriptions {
                native,
                retry,
                profiles: None,
                executor: None,
                members: None,
                mcp_authority: None,
                mcp_catalog: None,
                skills: None,
                lsp: None,
                bot_config: Some(bot_config),
            };
            let sources = latest.read_and_mark(Some((0, authorized)));
            let before = thread.snapshot().runtime_bundle.revision;
            tokio::time::timeout(
                REFRESH_TIMEOUT,
                runtime.refresh_thread_catalog(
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

async fn save_fixture_bot(
    runtime: &StudioRuntime,
    workspace_id: &str,
    revision: u64,
    tools_enabled: bool,
) -> anyhow::Result<()> {
    runtime
        .save_bot(SaveBotRequest {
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
    ConfigStore::new(ConfigPaths::from_config_dir(home)).save(&config)?;
    Ok((StudioRuntime::initialize(options(home)).await?, provider))
}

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

#[tokio::test]
async fn catalog_refresh_only_prepares_the_authorized_active_workspace_at_scale()
-> anyhow::Result<()> {
    use crate::studio::store::directory::{DirectoryDelta, SessionDirectoryUpsert};
    use std::sync::atomic::Ordering;

    for (history, active) in [(10, 1), (100, 2), (1000, 4)] {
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
                history_delta.session_upserts.append(&mut delta.session_upserts);
                history_delta.agent_upserts.append(&mut delta.agent_upserts);
            }
            runtime.agent_facility.product_events.commit_directory(history_delta).await?;
            assert!(runtime.sessions.observed_threads().is_empty());

            let mut threads = Vec::new();
            for index in 0..active {
                let workspace_id = if index == 0 { &project.id } else { &other_project.id };
                let record = runtime.create_thread(workspace_id, "Active catalog fixture").await?;
                threads.push(runtime.ensure_thread_owner(&record.id).await?);
            }
            for thread in &threads {
                wait_for_catalog_after(thread, 1).await?;
            }
            let revisions = threads.iter().map(|thread| thread.snapshot().runtime_bundle.revision)
                .collect::<Vec<_>>();
            let before = runtime.tool_refresh.prepared.load(Ordering::Relaxed);
            let start = std::time::Instant::now();
            save_fixture_bot(&runtime, &project.id, 0, true).await?;
            wait_for_catalog_after(&threads[0], revisions[0]).await?;
            let elapsed = start.elapsed();
            let prepared = runtime.tool_refresh.prepared.load(Ordering::Relaxed) - before;
            assert_eq!(prepared, 1);
            for (thread, revision) in threads.iter().zip(revisions).skip(1) {
                assert_eq!(thread.snapshot().runtime_bundle.revision, revision);
            }
            assert_eq!(runtime.sessions.observed_threads().len(), active);
            assert_eq!(runtime.tool_refresh.scans.load(Ordering::Relaxed), active);
            eprintln!("catalog scope history={history} active={active} candidates={prepared} elapsed_us={}", elapsed.as_micros());
            Ok::<_, anyhow::Error>(())
        }.await;
        let shutdown = runtime.shutdown_runtime().await;
        let requests = provider.finish().await;
        result?;
        shutdown?;
        requests?;
    }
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
