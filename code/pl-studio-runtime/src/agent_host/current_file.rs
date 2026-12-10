use std::path::PathBuf;

pub(crate) use pl_studio_storage::current_file::{CURRENT_FILE_NAME, CurrentRead};
use pl_studio_storage::current_file::{CurrentFile, LegacyCurrentCodec};

/// The persisted writer is storage-owned; only historical decoding is injected.
pub(crate) fn current_file(directory: PathBuf, thread_id: String) -> CurrentFile {
    CurrentFile::new(directory, thread_id, legacy_codec())
}

pub(crate) fn legacy_codec() -> LegacyCurrentCodec {
    use pl_studio_migration::current;
    LegacyCurrentCodec {
        schema_version: current::schema_version,
        recognizes: current::is_legacy,
        decode: current::decode_legacy,
    }
}

/// Explicit history-upgrade read boundary. Verify the decoded Current and preserve its exact bytes.
#[cfg(test)]
pub(crate) async fn read_for_upgrade(
    directory: impl Into<PathBuf>,
    thread_id: &str,
) -> Result<(ThreadCurrent, Vec<u8>)> {
    let file = CurrentFile::new(directory.into(), thread_id.to_owned());
    file.load_with_bytes(CurrentRead::Maintenance)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Thread current is missing"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::{
        context::{ContextRecord, ContextSource, OpaquePayload},
        model::ToolCallMode,
        thread::current::{CurrentModelCall, SavedModelPhase},
    };

    #[tokio::test]
    async fn current_is_self_contained_even_with_unreadable_history() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let history = directory.path().join("history.sqlite");
        std::fs::write(&history, b"not a SQLite database")?;
        let file = CurrentFile::new(directory.path().into(), "file-test".into());
        assert!(file.load().await?.is_none());
        let epoch = RuntimeEpoch::new();
        let mut current = ThreadCurrent::new("file-test".into(), epoch);
        current.saved_at = 123;
        current.state.context.records = vec![ContextRecord {
            id: "long-user-record".into(),
            turn_id: None,
            source: ContextSource::User,
            content: vec![ContextContent::Text {
                text: "完整正文".repeat(32 * 1024).into(),
            }],
            tool_calls: Vec::new(),
            tool_data: Default::default(),
        }]
        .into();
        current.model_call = Some(CurrentModelCall {
            source_run_id: epoch,
            source_execution_id: "execution".into(),
            source_turn_id: "turn".into(),
            source_attempt_id: "attempt".into(),
            tools: Arc::from([]),
            tool_call_mode: ToolCallMode::Sequential,
            solo_tool_ids: Arc::from([]),
            prepared_parameters: None,
            phase: SavedModelPhase::Streaming {
                stream: OpaquePayload::new("test.stream", 1, "{\"path\":\"src/ma")?,
            },
        });
        let expected = serde_json::to_value(&current)?;
        file.save(current).await?;
        let restored = file.load().await?.expect("complete current exists");
        assert_eq!(serde_json::to_value(restored)?, expected);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(directory.path().join(CURRENT_FILE_NAME))?
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "new current files are private");
        }
        let smaller = ThreadCurrent::new("file-test".into(), epoch);
        file.save(smaller.clone()).await?;
        assert_eq!(
            serde_json::to_value(file.load().await?.expect("overwritten current exists"))?,
            serde_json::to_value(smaller)?,
            "overwriting a longer current must not leave a trailing fragment"
        );
        assert_eq!(std::fs::read(history)?, b"not a SQLite database");
        assert_eq!(
            std::fs::read_dir(directory.path())?.count(),
            2,
            "no blob/manifest/history artifacts"
        );
        Ok(())
    }

    #[tokio::test]
    async fn upgrade_read_preserves_the_exact_existing_current_bytes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let current = ThreadCurrent::new("file-test".into(), RuntimeEpoch::new());
        let bytes = serde_json::to_vec_pretty(&current)?;
        std::fs::write(directory.path().join(CURRENT_FILE_NAME), &bytes)?;

        let (restored, exact) =
            read_for_upgrade(directory.path().to_path_buf(), "file-test").await?;

        assert_eq!(restored.thread_id, "file-test");
        assert_eq!(exact, bytes);
        Ok(())
    }

    #[tokio::test]
    async fn rejects_corruption_unknown_schema_wrong_thread_and_missing_fields_without_mutation()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let file = CurrentFile::new(directory.path().into(), "file-test".into());
        let current = ThreadCurrent::new("file-test".into(), RuntimeEpoch::new());
        let mut future = current.clone();
        future.schema_version = 99;
        let mut other = current.clone();
        other.thread_id = "another-thread".into();
        let mut missing = serde_json::to_value(&current)?;
        missing.as_object_mut().unwrap().remove("state");
        for bytes in [
            b"{broken json".to_vec(),
            serde_json::to_vec(&future)?,
            serde_json::to_vec(&other)?,
            serde_json::to_vec(&missing)?,
        ] {
            let path = directory.path().join("current.json");
            std::fs::write(&path, &bytes)?;
            assert!(file.load().await.is_err());
            assert_eq!(
                std::fs::read(&path)?,
                bytes,
                "invalid current is retained, not migrated or replaced"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn validates_retained_asset_length_and_presence_without_history() -> Result<()> {
        use std::io::Read as _;

        let directory = tempfile::tempdir()?;
        let resources = FileResourceStore::new(directory.path().join("resources"));
        let original_content = b"durable attachment";
        let reference = resources
            .retain_bytes(
                Arc::from(original_content.as_slice()),
                "application/octet-stream",
            )
            .await?;
        let file = CurrentFile::new(directory.path().into(), "file-test".into());
        let mut current = ThreadCurrent::new("file-test".into(), RuntimeEpoch::new());
        current.state.context.records = vec![ContextRecord {
            id: "attachment-record".into(),
            turn_id: None,
            source: ContextSource::User,
            content: vec![ContextContent::Resource {
                reference: reference.clone(),
            }],
            tool_calls: Vec::new(),
            tool_data: Default::default(),
        }]
        .into();
        file.save(current).await?;
        assert!(file.load().await?.is_some());
        let mut actual_content = Vec::new();
        resources
            .open_file(reference.clone(), CancellationToken::new())
            .await?
            .read_to_end(&mut actual_content)?;
        assert_eq!(actual_content, original_content.as_slice());
        let path = directory.path().join("current.json");
        let original = std::fs::read(&path)?;
        let asset = directory.path().join("resources").join(
            reference
                .id()
                .strip_prefix(pl_studio_storage::resource_store::RESOURCE_ID_PREFIX)
                .unwrap(),
        );
        std::fs::write(&asset, b"short")?;
        assert!(file.load().await.is_err());
        assert_eq!(std::fs::read(&path)?, original);
        std::fs::remove_file(asset)?;
        assert!(file.load().await.is_err());
        assert_eq!(std::fs::read(path)?, original);
        Ok(())
    }
}

#[cfg(test)]
mod attachment_tests;
