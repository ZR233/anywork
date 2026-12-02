use std::time::Duration;

use any_agent::tool::opaque::RegistryError;
use anyhow::Context as _;

use super::*;
use crate::studio::bot_archive_test_host::BotArchiveTestHost;
use crate::thread_assembler::ThreadAssemblyError;
use crate::{BotSecretUpdate, SaveBotRequest};

const BOT_TOOL_IDS: [&str; 4] = [
    "list_bots",
    "list_bot_conversations",
    "read_bot_messages",
    "send_bot_message",
];
const REFRESH_TIMEOUT: Duration = Duration::from_secs(10);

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
    let host = BotArchiveTestHost::new(&root.path().join("home")).await?;
    let runtime = &host.runtime;
    let result = async {
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime.create_thread(&project.id, "Catalog").await?;
        let thread = runtime.ensure_thread_owner(&root.id).await?;
        assert_bot_tools_unknown(&thread)
            .await
            .context("before authorization")?;

        for (revision, tools_enabled, phase) in [(0, true, "grant"), (1, false, "revoke")] {
            let base_revision = thread.snapshot().runtime_bundle.revision;
            let mut snapshots = thread.subscribe();
            save_fixture_bot(runtime, &project.id, revision, tools_enabled).await?;

            let mut observed_revision = base_revision;
            // Reveal can publish snapshots. During revocation only observe the
            // installed catalog until all previously revealed tools are gone.
            let refresh = tokio::time::timeout(REFRESH_TIMEOUT, async {
                while let Some(snapshot) = snapshots.next().await {
                    if snapshot.runtime_bundle.revision <= observed_revision {
                        continue;
                    }
                    observed_revision = snapshot.runtime_bundle.revision;
                    if tools_enabled {
                        match thread
                            .reveal_tools(BOT_TOOL_IDS.map(str::to_owned).to_vec())
                            .await
                        {
                            Ok(()) => return Ok(()),
                            Err(ThreadError::Registry(RegistryError::UnknownIdentity(_))) => {}
                            Err(error) => return Err(error.into()),
                        }
                    } else if !snapshot
                        .discovered_tools
                        .iter()
                        .any(|tool| BOT_TOOL_IDS.contains(&tool.tool_id.as_str()))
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

            let discovered = thread.snapshot().discovered_tools;
            for id in BOT_TOOL_IDS {
                anyhow::ensure!(
                    discovered.iter().any(|tool| tool.tool_id == id) == tools_enabled,
                    "Bot tool {phase}: unexpected discovery state for {id}",
                );
            }
            if !tools_enabled {
                assert_bot_tools_unknown(&thread)
                    .await
                    .context("after revocation")?;
            }
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn catalog_refresh_retries_a_previous_fingerprint_after_another_bundle_installs()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let host = BotArchiveTestHost::new(&root.path().join("home")).await?;
    let runtime = &host.runtime;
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
                save_fixture_bot(runtime, &project.id, revision, tools_enabled).await?;
            }
            let mut sources = CatalogSources::default();
            sources.observe_bots(&runtime.read_bots().await?);
            let (_updates, latest) = tokio::sync::watch::channel(sources.clone());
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
            if tools_enabled {
                thread
                    .reveal_tools(BOT_TOOL_IDS.map(str::to_owned).to_vec())
                    .await?;
            } else {
                assert_bot_tools_unknown(&thread).await?;
            }
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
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
        let stopping = tokio_util::sync::CancellationToken::new();
        let mut attempted = None;

        let without_authorization = CatalogSources::default();
        save_fixture_bot(runtime, &project.id, 0, true).await?;
        let mut with_authorization = CatalogSources::default();
        with_authorization.observe_bots(&runtime.read_bots().await?);

        for (sources, authorized, revoke) in [
            (&without_authorization, false, false),
            (&with_authorization, true, false),
            (&without_authorization, false, true),
        ] {
            if revoke {
                save_fixture_bot(runtime, &project.id, 1, false).await?;
            }
            let (_updates, latest) = tokio::sync::watch::channel(sources.clone());
            let before = thread.snapshot().runtime_bundle.revision;
            tokio::time::timeout(
                REFRESH_TIMEOUT,
                runtime.refresh_thread_catalog(
                    sources,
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
            if authorized {
                thread
                    .reveal_tools(BOT_TOOL_IDS.map(str::to_owned).to_vec())
                    .await?;
            } else {
                assert_bot_tools_unknown(&thread).await?;
            }
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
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

async fn assert_bot_tools_unknown(thread: &AgentHost) -> anyhow::Result<()> {
    for id in BOT_TOOL_IDS {
        let result = thread.reveal_tools(vec![id.into()]).await;
        anyhow::ensure!(
            matches!(&result, Err(ThreadError::Registry(RegistryError::UnknownIdentity(actual))) if actual == id),
            "expected UnknownIdentity({id}), got {result:?}",
        );
    }
    Ok(())
}
