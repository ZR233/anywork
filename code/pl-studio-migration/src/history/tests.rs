use super::*;
use pl_studio_storage::history::{HistoryDemand, HistoryLimits, HistoryStore};

#[tokio::test]
async fn history_admission_rejects_older_checkpoint_and_future_metadata_without_writes()
-> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("history.sqlite");
    for (ddl, expected) in [
        (
            "CREATE TABLE history_meta(id INTEGER PRIMARY KEY, schema_version INTEGER);
             INSERT INTO history_meta VALUES(1,24);",
            "requires upgrading through an earlier release",
        ),
        (
            "CREATE TABLE history_store_meta(singleton INTEGER PRIMARY KEY, schema_version INTEGER);
             INSERT INTO history_store_meta VALUES(1,30);",
            "unsupported history schema version 30",
        ),
    ] {
        let db = schema::connect(&path, false, true).await?;
        db.execute_unprepared(ddl).await?;
        db.close().await?;
        let original = std::fs::read(&path)?;
        let error = inspect_history(&path, "thread", directory.path()).await.unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(std::fs::read(&path)?, original);
        assert!(!directory.path().join("migration-backups").exists());
        assert!(!path.with_extension("sqlite.writer.lock").exists());
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

#[tokio::test]
async fn current_history_admission_needs_no_migration_and_reads_committed_event()
-> anyhow::Result<()> {
    use pl_studio_storage::history::{HistoryEvent, HistoryEventKind, HistoryTimelineRole};
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("history.sqlite");
    let store = HistoryStore::open(&path, "thread", HistoryLimits::default()).await?;
    assert_eq!(
        store
            .accept_batch(&[HistoryEvent::new(
                "run-started",
                HistoryEventKind::RunStarted,
                HistoryTimelineRole::Hidden,
                1
            )])
            .await?,
        [1]
    );
    store.flush().await?;
    store.close().await?;
    let original = std::fs::read(&path)?;
    assert_eq!(
        inspect_history(&path, "thread", directory.path()).await?,
        HistoryMaintenance::Current
    );
    let reader = HistoryStore::open_reader(&path, "thread", HistoryLimits::default()).await?;
    let event = reader
        .read_event("run-started".into(), HistoryDemand::default())
        .await?;
    assert_eq!(event.kind, HistoryEventKind::RunStarted);
    reader.close().await;
    assert_eq!(std::fs::read(&path)?, original);
    assert!(!directory.path().join("migration-backups").exists());
    Ok(())
}

#[tokio::test]
async fn isolated_admission_does_not_initialize_missing_or_empty_history_with_pending_report()
-> anyhow::Result<()> {
    for empty_file_exists in [false, true] {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("history.sqlite");
        let report = directory
            .path()
            .join(BACKUP_ROOT_SCHEMA27)
            .join(PENDING_REPORT_FILE);
        std::fs::create_dir_all(report.parent().unwrap())?;
        let journal_bytes = b"unresolved migration must be preserved";
        std::fs::write(&report, journal_bytes)?;
        if empty_file_exists {
            std::fs::File::create(&path)?;
        }

        let error = prepare_isolated_history(&path, "bot-session", directory.path())
            .await
            .expect_err("a pending report blocks even an uninitialized History");
        assert!(
            error.to_string().contains("unfinished migration report"),
            "{error}"
        );
        assert_eq!(std::fs::read(&report)?, journal_bytes);
        if empty_file_exists {
            assert!(std::fs::read(&path)?.is_empty());
        } else {
            assert!(!path.try_exists()?);
        }
    }
    Ok(())
}
