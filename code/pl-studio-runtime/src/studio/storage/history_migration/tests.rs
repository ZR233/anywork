use std::path::Path;

use pl_studio_storage::history::maintenance;
use sea_orm::{ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement, Value};
use serde_json::json;

const SCHEMA27: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../pl-studio-migration/src/history/fixtures/schema27.sql"
));

async fn connect(path: &Path, read_only: bool, create: bool) -> anyhow::Result<DatabaseConnection> {
    Ok(Database::connect(maintenance::file_options(path, read_only, create).await?).await?)
}

fn statement(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Sqlite, sql, values)
}

fn legacy_failed_turn(thread_id: &str, kind: &str) -> serde_json::Value {
    json!({
        "id": "turn-old", "threadId": thread_id, "revision": 2, "updatedAt": 20,
        "state": {"kind": "failed", "data": {
            "startedAt": 10, "completedAt": 20, "failure": {
                "category": if kind == "capacity" { "providerCapacity" } else { "provider" },
                "providerKind": kind,
                "code": "old-provider-code", "httpStatus": 429, "message": "old diagnostic",
                "retry": {"kind": "retryable", "retry_after_ms": u64::MAX}
            }
        }}
    })
}

#[tokio::test]
async fn product_conversation_open_prepares_history_from_6_52() -> anyhow::Result<()> {
    use crate::runtime_test_support::Environment;
    use crate::studio::paths::StudioPaths;

    let mut env = Environment::new(vec![], vec![]).await?;
    let result = async {
        let thread = env
            .runtime
            .create_thread(&env.project.id, "legacy history")
            .await?;
        let paths = StudioPaths::from_home(env.home.clone())
            .session_paths(&thread.workspace_id, &thread.id)?;
        env.runtime.shutdown_runtime().await?;
        let path = paths.history_database();
        std::fs::remove_file(&path)?;
        let db = connect(&path, false, true).await?;
        db.execute_unprepared(SCHEMA27).await?;
        db.execute_raw(statement(
            "INSERT INTO history_store_meta VALUES(1,27,'fixture-db',?)",
            vec![thread.id.clone().into()],
        )).await?;
        db.execute_unprepared("PRAGMA user_version=1").await?;

        let turn = legacy_failed_turn(&thread.id, "capacity").to_string();
        let detail = json!({
            "head": {
                "turnId": "turn-old", "state": "failed",
                "contextDisposition": "active", "updatedAt": 20000, "detailEventId": "detail"
            },
            "bodies": [{"key": "turn_detail", "role": "canonical_payload",
                        "byteLength": turn.len(), "inlineText": turn}]
        })
        .to_string();
        db.execute_raw(statement(
            "INSERT INTO history_events(seq,event_id,kind,timeline_role,recorded_at,turn_id,row_scope,row_key,is_anchor,payload_schema,payload_json)
             VALUES(1,'detail','turn_ended',0,1,'turn-old','turn','turn:turn-old',1,'anywork.turn/1',?)",
             vec![detail.clone().into()],
        )).await?;
        db.close().await?;
        #[cfg(feature = "history-migration")]
        let current = std::fs::read(paths.context_database())?;
        #[cfg(not(feature = "history-migration"))]
        let original_history = std::fs::read(&path)?;
        let backups = paths
            .root()
            .join("migration-backups/history-27-maintenance-2");
        env.restart().await?;

        let Err(error) = env.runtime.open_conversation_feed(&thread.id, 16).await else {
            panic!("read-only open accepted a revision 1 history");
        };
        #[cfg(feature = "history-migration")]
        assert!(format!("{error:#}").contains(
            "history schema 27 requires explicit maintenance to reach schema 29"
        ));
        #[cfg(not(feature = "history-migration"))]
        assert!(format!("{error:#}").contains("official build with History migration enabled"));
        assert!(!backups.exists());

        #[cfg(not(feature = "history-migration"))]
        {
            let current_path = paths.legacy_current_file();
            let mut old_current = serde_json::to_value(pl_studio_storage::current_file::load_checkpoint(paths.root(), &thread.id).await?)?;
            std::fs::remove_file(paths.context_database())?;
            old_current["schemaVersion"] = 1.into();
            let old_current = serde_json::to_vec(&old_current)?;
            std::fs::write(&current_path, &old_current)?;
            let Err(error) = env.runtime.open_conversation_feed_with_maintenance(&thread.id, 16).await else {
                panic!("maintenance accepted legacy History without the feature");
            };
            assert!(format!("{error:#}").contains("official build with History migration enabled"));
            assert!(!backups.exists());
            assert_eq!(std::fs::read(&path)?, original_history);
            assert_eq!(std::fs::read(&current_path)?, old_current);
            assert!(!paths.root().join("migration-backups").exists());
        }

        #[cfg(feature = "history-migration")]
        {
            for _ in 0..2 {
                let feed = env
                    .runtime
                    .open_conversation_feed_with_maintenance(&thread.id, 16)
                    .await?;
                let meta = feed.session_meta_snapshot();
                feed.close().await;
                assert!(!meta.execution_present);
                let turn = meta.last_turn.expect("saved turn after migration");
                assert_eq!(turn.id, "turn-old");
                let mut expected = legacy_failed_turn(&thread.id, "capacity");
                let failure = &mut expected["state"]["data"]["failure"];
                failure["providerKind"] = json!("unknown");
                failure["retry"] =
                    json!({"kind": "retryable", "retryAfterMs": u64::MAX.to_string()});
                assert_eq!(turn, serde_json::from_value::<pl_studio_protocol::prelude::Turn>(expected)?);
            }
            let db = connect(&path, true, false).await?;
            assert_eq!(maintenance::require_current(&db, &thread.id).await?.0, "fixture-db");
            db.close().await?;
            let operations = std::fs::read_dir(backups)?.collect::<std::io::Result<Vec<_>>>()?;
            assert_eq!(operations.len(), 1);
            let backup = connect(
                &operations[0].path().join("history.v27.sqlite"),
                true,
                false,
            )
            .await?;
            let revision: i64 = backup.query_one_raw(statement("PRAGMA user_version", vec![])).await?.unwrap().try_get_by_index(0)?;
            assert_eq!(revision, 1);
            let original: String = backup.query_one_raw(statement("SELECT payload_json FROM history_events WHERE event_id='detail'", vec![])).await?.unwrap().try_get_by_index(0)?;
            assert_eq!(original, detail);
            backup.close().await?;
            assert_eq!(std::fs::read(paths.context_database())?, current);
        }
        assert!(env.root_provider.recorded().is_empty());
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[cfg(not(feature = "history-migration"))]
#[tokio::test]
async fn history_disabled_admission_blocks_legacy_and_unfinished_before_writes()
-> anyhow::Result<()> {
    use super::prepare_history;
    use crate::history::{HistoryLimits, HistoryStore};

    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let path = root.join("history.sqlite");
    // Missing without a journal still admits the normal initializer.
    prepare_history(&path, root, "thread").await?;
    assert!(!path.exists());

    let db = connect(&path, false, true).await?;
    db.execute_unprepared(
        "CREATE TABLE history_store_meta(singleton INTEGER PRIMARY KEY, schema_version INTEGER);
                           INSERT INTO history_store_meta VALUES(1,28);",
    )
    .await?;
    db.close().await?;
    let original = std::fs::read(&path)?;
    let error = prepare_history(&path, root, "thread").await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("history schema 28 needs maintenance"),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("official build with History migration enabled")
    );
    assert_eq!(std::fs::read(&path)?, original);
    let writer_lock = root.join("history.sqlite.writer.lock");
    assert!(!writer_lock.exists());
    std::fs::remove_file(&path)?;

    let marker = root.join("migration-backups/history-28-to-29/pending-upgrade-report.json");
    std::fs::create_dir_all(marker.parent().unwrap())?;
    std::fs::write(&marker, b"unopened journal fixture")?;
    let error = prepare_history(&path, root, "thread").await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("missing with an unfinished migration report")
    );
    assert!(
        error
            .to_string()
            .contains("official build with History migration enabled")
    );
    assert!(!path.exists());
    assert!(!writer_lock.exists());
    std::fs::remove_file(&marker)?;

    let store = HistoryStore::open(&path, "thread", HistoryLimits::default()).await?;
    store.close().await?;
    std::fs::remove_file(&writer_lock)?;
    prepare_history(&path, root, "thread").await?;
    std::fs::write(&marker, b"unopened journal fixture")?;
    let original = std::fs::read(&path)?;
    let error = prepare_history(&path, root, "thread").await.unwrap_err();
    assert!(error.to_string().contains("unfinished migration report"));
    assert!(
        error
            .to_string()
            .contains("official build with History migration enabled")
    );
    assert_eq!(std::fs::read(&marker)?, b"unopened journal fixture");
    assert_eq!(std::fs::read(&path)?, original);
    assert!(!writer_lock.exists());
    Ok(())
}

#[tokio::test]
async fn legacy_toml_checkpoint_requires_an_earlier_version() -> anyhow::Result<()> {
    use super::prepare_history;
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let checkpoint = root.join("state.toml");
    let history = root.join("history.sqlite");
    let original = b"version = 3\n";
    std::fs::write(&checkpoint, original)?;

    let error = prepare_history(
        &history,
        root,
        "thread",
        #[cfg(feature = "history-migration")]
        &crate::studio::storage::coordinator::new_storage_coordinator(),
    )
    .await
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("requires upgrading through an earlier release")
    );
    assert_eq!(std::fs::read(checkpoint)?, original);
    assert!(!history.exists());
    assert!(!root.join("migration-backups").exists());
    Ok(())
}
