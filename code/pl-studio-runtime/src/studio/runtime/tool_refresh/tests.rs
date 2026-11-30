use std::time::Duration;

use anyhow::Context as _;
use pl_core::tool::opaque::RegistryError;

use super::*;
use crate::thread_assembler::ThreadAssemblyError;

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
    use crate::studio::bot_archive_test_host::BotArchiveTestHost;
    use crate::{BotSecretUpdate, SaveBotRequest};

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
            runtime
                .save_bot(SaveBotRequest {
                    operation_id: format!("bot-tools-{revision}"),
                    bot_id: Some("refresh-fixture".into()),
                    expected_config_revision: revision,
                    name: "Refresh fixture".into(),
                    workspace_id: project.id.clone(),
                    app_id: "cli_refresh_fixture".into(),
                    secret: BotSecretUpdate::Clear,
                    enabled: false,
                    tools_enabled,
                    model_route: None,
                })
                .await?;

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

async fn assert_bot_tools_unknown(thread: &ThreadHandle) -> anyhow::Result<()> {
    for id in BOT_TOOL_IDS {
        let result = thread.reveal_tools(vec![id.into()]).await;
        anyhow::ensure!(
            matches!(&result, Err(ThreadError::Registry(RegistryError::UnknownIdentity(actual))) if actual == id),
            "expected UnknownIdentity({id}), got {result:?}",
        );
    }
    Ok(())
}
