pub(crate) mod calls;
pub(crate) mod coordinator;
pub(crate) mod history_migration;
#[cfg(test)]
mod sqlite_util;
pub(crate) mod state;
pub(crate) mod thread_writer;
pub(crate) mod tool_task;
#[cfg(test)]
mod write_behind_tests;

#[cfg(test)]
mod schema_admission_tests {
    use anyhow::Result;
    use sea_orm::ConnectionTrait;

    async fn raw_database(path: &std::path::Path) -> Result<sea_orm::DatabaseConnection> {
        Ok(sea_orm::Database::connect(
            crate::studio::paths::sqlite_file_options(
                path,
                crate::studio::paths::SqliteFileMode::Create,
                |options| options,
            )
            .await?,
        )
        .await?)
    }

    /// All Studio-owned database families reject unknown future formats and migration names before
    /// a writer changes the SQLite file. This also covers takeover of supported pre-framework files.
    #[tokio::test]
    async fn studio_databases_adopt_current_files_and_refuse_future_writes() -> Result<()> {
        use crate::studio::{StudioStore, paths::StudioPaths, storage::calls::CallsStore};
        use sea_orm::{DatabaseBackend, Statement};
        // Schema 26 has no session_checkpoint, so the old future-checkpoint fault is not copied.
        for family in ["product", "history", "calls"] {
            for fault in ["format", "migration", "missing_table"] {
                let directory = tempfile::tempdir()?;
                let paths = StudioPaths::resolve(Some(directory.path().to_path_buf()))?;
                let path = match family {
                    "product" => paths.database(),
                    "calls" => paths.calls_database(),
                    _ => directory.path().join("history.sqlite"),
                };
                for generation in 0..2 {
                    match family {
                        // Reopening an existing installation requires both databases, so seed
                        // the calls ledger next to the product database for the reopen checks.
                        "product" => {
                            StudioStore::open(&path).await?.product().close().await?;
                            CallsStore::prepare(&paths.calls_database())
                                .await?
                                .close()
                                .await?;
                        }
                        "calls" => CallsStore::prepare(&path).await?.close().await?,
                        _ => {
                            crate::history::HistoryStore::open(
                                &path,
                                "adoption",
                                crate::history::HistoryLimits::default(),
                            )
                            .await?
                            .close()
                            .await?;
                        }
                    }
                    if generation == 0 && family == "product" {
                        let db = raw_database(&path).await?;
                        db.execute_unprepared("DROP TABLE seaql_migrations").await?;
                        db.close().await?;
                    }
                }
                let db = raw_database(&path).await?;
                let completed = db
                    .query_all_raw(Statement::from_string(
                        DatabaseBackend::Sqlite,
                        "SELECT version FROM seaql_migrations",
                    ))
                    .await?;
                assert!(!completed.is_empty(), "current {family} must be enrolled");
                if fault == "migration" {
                    db.execute_unprepared(
                    "INSERT INTO seaql_migrations(version,applied_at) VALUES('m99999999_future',1)",
                )
                .await?;
                } else if fault == "missing_table" {
                    db.execute_unprepared(match family {
                        "product" => "DROP TABLE seaql_migrations; DROP TABLE studio_objects",
                        "calls" => "DROP TABLE seaql_migrations; DROP TABLE agent_statistics",
                        _ => "DROP TABLE history_events",
                    })
                    .await?;
                } else {
                    db.execute_unprepared(match family {
                        "product" => "PRAGMA user_version=999",
                        "calls" => "UPDATE calls_meta SET schema_version=999",
                        _ => {
                            "PRAGMA ignore_check_constraints=ON;
                             UPDATE history_store_meta SET schema_version=999;
                             PRAGMA ignore_check_constraints=OFF;"
                        }
                    })
                    .await?;
                }
                db.close().await?;
                let before = tokio::fs::read(&path).await?;
                let failure = match family {
                    "product" => StudioStore::open(&path).await.map(|_| ()),
                    "calls" => CallsStore::prepare(&path).await.map(|_| ()),
                    _ => crate::history::HistoryStore::open(
                        &path,
                        "adoption",
                        crate::history::HistoryLimits::default(),
                    )
                    .await
                    .map(|_| ())
                    .map_err(anyhow::Error::from),
                };
                assert!(failure.is_err(), "future {family} {fault} was accepted");
                assert_eq!(
                    tokio::fs::read(&path).await?,
                    before,
                    "future {family} changed"
                );
            }
        }
        Ok(())
    }
}
