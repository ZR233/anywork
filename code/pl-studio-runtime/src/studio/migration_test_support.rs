//! Shared disabled-migration regression scenarios.
//!
//! This module is compiled only for unit tests or the explicit integration-test support feature.
//! Each exported function runs one complete scenario; no private storage types escape.

#[cfg(any(test, not(feature = "config-document-migration")))]
mod configuration {
    #[cfg(not(feature = "config-document-migration"))]
    use crate::StudioStartupStage;
    use crate::studio::paths::StudioPaths;
    use crate::{StudioHostKind, StudioRuntime, StudioRuntimeOptions, StudioStartupErrorKind};
    use anyhow::Result;
    use std::path::Path;
    #[cfg(not(feature = "config-document-migration"))]
    use std::sync::Arc;

    #[cfg(not(feature = "config-document-migration"))]
    fn options(home: &Path) -> StudioRuntimeOptions {
        StudioRuntimeOptions {
            studio_home: Some(home.to_owned()),
            host: StudioHostKind::Test,
            skill_search: pl_tool::skill::SkillSearchOptions {
                include_default_user_dir: false,
                additional_dirs: Vec::new(),
            },
            ..StudioRuntimeOptions::desktop()
        }
    }

    pub(crate) async fn assert_pending_startup_recovery_untouched(
        startup_options: impl FnOnce(&Path) -> StudioRuntimeOptions,
    ) -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let home = temporary.path();
        let original = b"original configuration";
        std::fs::write(home.join("config.toml"), original)?;
        let backup = crate::studio::startup::StartupBackup::begin(
            home,
            "interrupted recovery fixture".into(),
        )?;
        let backup_root = std::path::PathBuf::from(backup.report().backup_path);
        drop(backup);
        let home_journal = home.join("startup-recovery.toml");
        let backup_journal = backup_root.join("recovery.toml");
        let archived = backup_root.join("original/config.toml");
        let pending_home = std::fs::read(&home_journal)?;
        let pending_backup = std::fs::read(&backup_journal)?;
        assert_eq!(std::fs::read(&archived)?, original);

        // Resuming would archive the unfinished default attempt under this same backup.
        let unpublished = home.join("data/unpublished");
        std::fs::create_dir_all(unpublished.parent().unwrap())?;
        std::fs::write(&unpublished, b"unpublished startup data")?;
        let error = StudioRuntime::initialize(startup_options(home))
            .await
            .err()
            .expect("startup must not resume whole-home recovery");
        assert_eq!(error.kind, StudioStartupErrorKind::RecoveryRequired);
        let error = anyhow::Error::new(error);
        let direct = format!("{error:#}");
        let mapped = crate::studio_error_from_anyhow_ref(&error);
        assert_eq!(mapped.code, crate::StudioErrorCode::Unavailable);
        assert!(
            direct.contains("host that supports interactive startup recovery"),
            "{direct}"
        );
        assert!(mapped.message.contains("支持交互恢复的宿主"), "{mapped}");
        assert_eq!(
            direct.contains("full build"),
            !cfg!(feature = "config-document-migration")
        );
        assert_eq!(
            mapped.message.contains("完整构建"),
            !cfg!(feature = "config-document-migration")
        );

        assert_eq!(std::fs::read(&home_journal)?, pending_home);
        assert_eq!(std::fs::read(&backup_journal)?, pending_backup);
        assert_eq!(std::fs::read(archived)?, original);
        assert_eq!(std::fs::read(unpublished)?, b"unpublished startup data");
        assert!(!home.join("config.toml").exists());
        assert_eq!(std::fs::read_dir(home.join("startup-backups"))?.count(), 1);
        assert_eq!(std::fs::read_dir(backup_root)?.count(), 2);

        let paths = StudioPaths::resolve(Some(home.into()))?;
        let _lock = crate::studio::runtime_lock::RuntimeLock::acquire(
            &paths.runtime_lock(),
            StudioHostKind::Cli,
        )?;
        Ok(())
    }

    #[cfg(not(feature = "config-document-migration"))]
    pub async fn startup_without_config_migration_preserves_pending_recovery_without_resuming_it()
    -> Result<()> {
        assert_pending_startup_recovery_untouched(options).await
    }

    #[cfg(not(feature = "config-document-migration"))]
    pub async fn configuration_maintenance_required_stops_before_layout_or_interactive_recovery()
    -> Result<()> {
        use std::sync::Mutex;

        for (relative, original) in [
            ("config.toml", b"schema_version = 34\n".as_slice()),
            ("agents/legacy.toml", b"schema_version = 1\n".as_slice()),
            (
                "schema-migration/journal.json",
                b"pending operation".as_slice(),
            ),
        ] {
            let temp = tempfile::tempdir()?;
            let home = temp.path();
            let source = home.join(relative);
            std::fs::create_dir_all(source.parent().unwrap())?;
            std::fs::write(&source, original)?;
            let stages = Arc::new(Mutex::new(Vec::new()));
            let observed = stages.clone();
            let error = StudioRuntime::initialize_with_observer(
                options(home),
                Arc::new(move |stage| observed.lock().unwrap().push(stage)),
            )
            .await
            .err()
            .expect("requires configuration startup maintenance with a full build");
            assert_eq!(
                error.kind,
                StudioStartupErrorKind::RecoveryRequired,
                "{error:#}"
            );
            let error = anyhow::Error::new(error);
            assert!(
                format!("{error:#}")
                    .contains("use a full build with configuration migration enabled"),
                "{error:#}"
            );
            assert!(!stages.lock().unwrap().iter().any(|stage| matches!(
                stage,
                StudioStartupStage::BackingUp | StudioStartupStage::Resetting
            )));
            assert_eq!(std::fs::read(source)?, original);
            assert!(!home.join("startup-backups").exists());
            assert!(!home.join("startup-recovery.toml").exists());
            assert!(!home.join("data").exists());
            assert!(!home.join("mcp").exists());
            assert_eq!(home.join("config.toml").exists(), relative == "config.toml");
        }
        Ok(())
    }
}
#[cfg(test)]
pub(crate) use configuration::assert_pending_startup_recovery_untouched;
#[cfg(not(feature = "config-document-migration"))]
pub use configuration::{
    configuration_maintenance_required_stops_before_layout_or_interactive_recovery,
    startup_without_config_migration_preserves_pending_recovery_without_resuming_it,
};

#[cfg(not(feature = "history-migration"))]
mod history {
    use sea_orm::ConnectionTrait as _;

    pub async fn history_disabled_admission_blocks_legacy_and_unfinished_before_writes()
    -> anyhow::Result<()> {
        use crate::history::{HistoryLimits, HistoryStore};
        use crate::studio::storage::history_migration::prepare_history;

        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let path = root.join("history.sqlite");
        // Missing without a journal still admits the normal initializer.
        prepare_history(&path, root, "thread").await?;
        assert!(!path.exists());

        let options =
            pl_studio_storage::history::maintenance::file_options(&path, false, true).await?;
        let db = sea_orm::Database::connect(options).await?;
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
}
#[cfg(not(feature = "history-migration"))]
pub use history::history_disabled_admission_blocks_legacy_and_unfinished_before_writes;

#[cfg(not(feature = "current-migration"))]
mod current {
    use anyhow::Result;

    pub async fn refuses_current_v3_resource_and_preserves_originals() -> Result<()> {
        use crate::agent_host::current_file::{CURRENT_FILE_NAME, CurrentRead, current_file};
        use crate::studio::storage::coordinator::new_storage_coordinator;
        use any_agent::{
            context::{
                ContextContent, ContextRecord, ContextSource, ResourceReference, content_hash,
            },
            thread::current::{RuntimeEpoch, ThreadCurrent},
        };
        use pl_studio_storage::resource_store::RESOURCE_ID_PREFIX;

        const THREAD: &str = "attachment-current";
        const MATERIAL: &[u8] = b"complete retained attachment";

        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let resources = root.join("resources");
        std::fs::create_dir(&resources)?;
        let digest = content_hash(MATERIAL);
        let key = digest.strip_prefix("sha256:").unwrap();
        let legacy_file = resources.join(key);
        std::fs::write(&legacy_file, MATERIAL)?;
        let legacy_id = format!("{RESOURCE_ID_PREFIX}{key}");
        let reference = ResourceReference::new(
            legacy_id.clone(),
            MATERIAL.len() as u64,
            "text/plain".into(),
        )?;
        let mut current = ThreadCurrent::new(THREAD.into(), RuntimeEpoch::new());
        current.state.context.records = vec![ContextRecord {
            id: "confirmed-input".into(),
            turn_id: None,
            source: ContextSource::User,
            content: vec![ContextContent::Resource { reference }],
            tool_calls: Vec::new(),
            tool_data: Default::default(),
        }]
        .into();
        let mut document = serde_json::to_value(current)?;
        document["schemaVersion"] = 3.into();
        document["state"]["context"]["records"][0]["content"][0]["reference"] = serde_json::json!({"id": legacy_id, "contentDigest": digest, "byteLen": MATERIAL.len(), "mediaType": "text/plain"});
        let original = serde_json::to_vec_pretty(&document)?;
        std::fs::write(root.join(CURRENT_FILE_NAME), &original)?;

        let error = new_storage_coordinator()
            .upgrade_current_for_recovery(THREAD, root.to_owned())
            .await
            .expect_err("a build without current-migration cannot upgrade a legacy Current");
        assert!(
            format!("{error:#}").contains("current-migration"),
            "the refusal must name the missing capability: {error}"
        );
        assert!(
            current_file(root.into(), THREAD.into())
                .read(CurrentRead::Strict)
                .await
                .is_err(),
            "the strict reader must still reject the untouched legacy document"
        );
        assert_eq!(std::fs::read(root.join(CURRENT_FILE_NAME))?, original);
        assert_eq!(std::fs::read(&legacy_file)?, MATERIAL);
        assert_eq!(
            std::fs::read_dir(&resources)?.count(),
            1,
            "no legacy resource may be materialized before the refusal"
        );
        assert!(!root.join("migration-backups").exists());
        Ok(())
    }
}
#[cfg(not(feature = "current-migration"))]
pub use current::refuses_current_v3_resource_and_preserves_originals;
