use super::*;
use crate::thread_assembler::ThreadAssemblyError;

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
    use futures::StreamExt;
    use pl_core::tool::opaque::RegistryError;

    let root = tempfile::tempdir()?;
    let host = BotArchiveTestHost::new(&root.path().join("home")).await?;
    let runtime = &host.runtime;
    let result = async {
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime.create_thread(&project.id, "Catalog").await?;
        let thread = runtime.ensure_thread_owner(&root.id).await?;
        let ids = ["list_bots", "list_bot_conversations", "read_bot_messages", "send_bot_message"];
        for id in ids {
            assert!(matches!(thread.reveal_tools(vec![id.into()]).await,
                Err(ThreadError::Registry(RegistryError::UnknownIdentity(actual))) if actual == id));
        }
        let mut snapshots = thread.subscribe();
        for (revision, tools_enabled) in [(0, true), (1, false)] {
            runtime.save_bot(SaveBotRequest {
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
            }).await?;
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                loop {
                    match thread.reveal_tools(ids.map(str::to_owned).to_vec()).await {
                        Ok(()) if tools_enabled => break,
                        Err(ThreadError::Registry(RegistryError::UnknownIdentity(_))) if !tools_enabled => break,
                        Ok(()) | Err(ThreadError::Registry(RegistryError::UnknownIdentity(_))) => {},
                        Err(error) => return Err(error.into()),
                    }
                    anyhow::ensure!(snapshots.next().await.is_some(), "Thread closed during Bot catalog update");
                }
                Ok::<_, anyhow::Error>(())
            }).await??;
            let discovered = thread.snapshot().discovered_tools;
            for id in ids {
                assert_eq!(discovered.iter().any(|tool| tool.tool_id == id), tools_enabled, "{id}");
            }
        }
        Ok::<_, anyhow::Error>(())
    }.await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}
