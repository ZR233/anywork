//! Startup data migration and recovery fault scenarios, using isolated product roots.
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};

use super::StudioRuntime;
use crate::studio::paths::StudioPaths;
use crate::{StudioHostKind, StudioRuntimeOptions, StudioStartupErrorKind, StudioStartupStage};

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

#[tokio::test]
async fn strict_startup_preserves_pending_recovery_without_resuming_it() -> Result<()> {
    assert_pending_startup_recovery_untouched(|home| {
        StudioRuntimeOptions::cli(Some(home.to_owned()))
    })
    .await
}

#[cfg(not(feature = "config-document-migration"))]
#[tokio::test]
async fn startup_without_config_migration_preserves_pending_recovery_without_resuming_it()
-> Result<()> {
    assert_pending_startup_recovery_untouched(options).await
}

async fn assert_pending_startup_recovery_untouched(
    startup_options: impl FnOnce(&Path) -> StudioRuntimeOptions,
) -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let home = temporary.path();
    let original = b"original configuration";
    std::fs::write(home.join("config.toml"), original)?;
    let backup =
        crate::studio::startup::StartupBackup::begin(home, "interrupted recovery fixture".into())?;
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
#[tokio::test]
async fn configuration_maintenance_required_stops_before_layout_or_interactive_recovery()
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
            format!("{error:#}").contains("use a full build with configuration migration enabled"),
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

#[tokio::test]
async fn cli_startup_leaves_existing_bot_directories_dormant() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let home = temporary.path();
    crate::studio::startup::storage_layout::prepare(&StudioPaths::resolve(Some(home.to_owned()))?)
        .await?;
    let directory = home.join("data/bots/bot-fixture-one");
    std::fs::create_dir_all(&directory)?;
    let original = b"invalid bot configuration must remain unopened";
    std::fs::write(directory.join("config.toml"), original)?;
    let mut options = options(home);
    options.host = StudioHostKind::Cli;
    options.configuration = crate::StudioConfigurationSource::Transient(Box::new(
        crate::StudioConfig::default_config()?,
    ));
    let runtime = StudioRuntime::initialize(options).await?;
    #[cfg(feature = "bot")]
    assert!(runtime.bots().read().await?.bots.is_empty());
    runtime.shutdown_runtime().await?;
    assert_eq!(std::fs::read(directory.join("config.toml"))?, original);
    Ok(())
}

#[tokio::test]
async fn strict_missing_configuration_closes_storage_and_never_creates_defaults() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let home = temporary.path();
    let error = StudioRuntime::initialize(StudioRuntimeOptions::cli(Some(home.to_owned())))
        .await
        .err()
        .expect("strict config required");
    assert_eq!(error.kind, StudioStartupErrorKind::Configuration);
    assert!(!home.join("config.toml").exists());
    assert!(!home.join("mcp").exists());
    assert!(!home.join("startup-backups").exists());
    let paths = StudioPaths::resolve(Some(home.into()))?;
    let _lock = crate::studio::runtime_lock::RuntimeLock::acquire(
        &paths.runtime_lock(),
        StudioHostKind::Cli,
    )?;
    let storage = crate::StudioStore::prepare_database(&paths.database()).await?;
    storage.product().close().await?;
    Ok(())
}

#[cfg(feature = "config-document-migration")]
async fn recover_defaults(
    home: &Path,
    broken: &Path,
    original: &[u8],
) -> Result<std::path::PathBuf> {
    let runtime = StudioRuntime::initialize(options(home)).await?;
    let report = runtime
        .lifecycle
        .startup_recovery
        .as_ref()
        .expect("recovery reported");
    let archived = std::path::PathBuf::from(&report.backup_path).join("original");
    assert_eq!(
        std::fs::read(archived.join(broken.strip_prefix(home)?))?,
        original
    );
    assert!(runtime.store.product().catalog().sessions().is_empty());
    let config = crate::config::ConfigStore::new(
        crate::config::ConfigPaths::from_config_dir(home),
        crate::config::test_config_environment(),
    )
    .load()?;
    assert_eq!(
        config.schema_version,
        crate::config::STUDIO_CONFIG_SCHEMA_VERSION
    );
    runtime.shutdown_runtime().await?;
    assert_eq!(std::fs::read_dir(home.join("startup-backups"))?.count(), 1);
    assert!(!home.join("startup-recovery.toml").exists());
    Ok(archived)
}

// Startup assertions need a durable fence while the runtime remains writable.
// The production shutdown stage also stops the writer and cannot serve this role.
async fn flush_current_writes(runtime: &StudioRuntime) -> Result<()> {
    runtime
        .store
        .product()
        .thread_persistence()
        .wait_for_drain()
        .await?;
    let repository = runtime.lifecycle.persistence.lock().await.clone();
    if let Some(repository) = repository {
        repository
            .flush()
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    }
    Ok(())
}

fn cold_session(paths: &StudioPaths) -> Result<crate::studio::paths::SessionPaths> {
    paths.session_paths("project-cold", "cold")
}

fn write_account_usage_settings_fixture(paths: &StudioPaths, value: &str) -> Result<()> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct SettingEntryFixture {
        key: String,
        value: String,
        updated_at: i64,
    }

    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct SettingsFixture {
        schema_version: u32,
        revision: u64,
        entries: Vec<SettingEntryFixture>,
    }

    let contents = toml::to_string(&SettingsFixture {
        schema_version: 1,
        revision: 2,
        entries: vec![SettingEntryFixture {
            key: "observed:accountUsage:v2".into(),
            value: value.into(),
            updated_at: 22,
        }],
    })?;
    std::fs::write(paths.settings_file(), contents)?;
    Ok(())
}

#[test]
fn agent_declaration_invariant_errors_are_internal_and_never_data_recovery_inputs() {
    let config_error = crate::ConfigRuntimeError::BundledAgentCatalog(anyhow::Error::new(
        crate::agent::catalog::AgentCatalogError::invalid("declaration invariant failure"),
    ));
    let input = crate::studio::startup::input_error(config_error);
    let startup = crate::studio::startup::StudioStartupError::input("prepare_configuration", input);
    assert_eq!(startup.kind, StudioStartupErrorKind::Internal);
}

#[tokio::test]
async fn canonical_project_without_sqlite_mirror_accepts_and_restores_new_thread() -> Result<()> {
    use crate::config::{ConfigPaths, ConfigStore, StudioConfig};
    use pl_model::config::{AccountConfig, AccountId, ModelRouteConfig};
    use pl_model::model::ModelDefinition;
    use pl_studio_storage::studio_store::directory::{DirectoryDelta, ProjectDirectoryRecord};

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    // This storage scenario creates a real Thread on the second startup. Give all three
    // startups one durable anonymous route, not a vendor default that needs external credentials.
    let endpoint = pl_provider_fixture::FixtureServer::start(Vec::new()).await?;
    let account_id = AccountId::new("storage-fixture")?;
    let route = ModelRouteConfig {
        account_id: account_id.clone(),
        model_id: "storage-model".into(),
        effort: None,
    };
    let mut config = StudioConfig::default_config()?;
    config.models.accounts.clear();
    config.models.accounts.insert(
        account_id,
        AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "Storage fixture",
                endpoint.base_url(),
            ),
            vec![ModelDefinition::compatible(&route.model_id)],
        ),
    );
    for selected in config
        .models
        .routes
        .values_mut()
        .chain(config.mode_model_routes.values_mut())
    {
        *selected = route.clone();
    }
    ConfigStore::new(
        ConfigPaths::from_config_dir(&home),
        crate::config::test_config_environment(),
    )
    .save(&config)?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    // Model a stop between canonical publication and its asynchronous SQLite mirror.
    runtime
        .store
        .product()
        .persist_directory_summaries(&DirectoryDelta::upsert_project(ProjectDirectoryRecord {
            id: "project-published".into(),
            kind: crate::WorkspaceKind::Project,
            name: "Published".into(),
            path: workspace.to_string_lossy().into_owned(),
            ssh_alias: None,
            created_at: 1,
            updated_at: 1,
            last_opened_at: None,
            closed: false,
        }))
        .await?;
    runtime.shutdown_runtime().await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let thread = runtime
        .create_thread("project-published", "incoming message")
        .await?;
    let flushed = flush_current_writes(&runtime).await;
    let shutdown = runtime.shutdown_runtime().await;
    flushed?;
    shutdown?;

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let persisted = runtime
        .store
        .product()
        .catalog()
        .get_session(&thread.id)
        .expect("canonical Thread survived restart");
    assert_eq!(persisted.workspace_id, "project-published");
    assert!(
        runtime
            .store
            .product()
            .paths()
            .session_paths("project-published", &thread.id)?
            .history_database()
            .exists()
    );
    assert!(runtime.runtime_snapshot().await?.startup_recovery.is_none());
    runtime.shutdown_runtime().await?;
    assert!(
        endpoint.finish().await?.is_empty(),
        "storage-only startup must not send inference"
    );
    Ok(())
}

#[cfg(feature = "bot")]
#[tokio::test]
async fn upgrade_preserves_legacy_bot_session_as_read_only() -> Result<()> {
    use crate::studio::paths::{SqliteFileMode, sqlite_file_options};
    use crate::studio::runtime::bot_archive_test_host::BotArchiveTestHost;
    use sea_orm::{ConnectionTrait, Database, DatabaseBackend, Statement};

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let bot_id = "bot-retired-fixture";
    let work = home
        .join("data")
        .join("bots")
        .join(bot_id)
        .join("workspace");
    let host = BotArchiveTestHost::new(&home).await?;
    tokio::fs::create_dir_all(&work).await?;
    let project = host
        .runtime
        .open_project(&work)
        .await
        .context("register legacy workspace fixture")?;
    let old = host
        .runtime
        .create_thread(&project.id, "historical session")
        .await?;
    let current = host
        .runtime
        .store
        .product()
        .registered_session_paths(&old.id)?
        .context_database();
    host.runtime
        .bots()
        .save(crate::SaveBotRequest {
            operation_id: "seed-retired-bot".into(),
            bot_id: Some(bot_id.into()),
            expected_config_revision: 0,
            name: "Retired connector".into(),
            workspace_id: project.id.clone(),
            app_id: "cli_retired_fixture".into(),
            secret: crate::BotSecretUpdate::Clear,
            enabled: false,
            tools_enabled: false,
            model_route: None,
        })
        .await?;
    host.runtime.shutdown_runtime().await?;
    let original = tokio::fs::read(&current)
        .await
        .context("read original desktop Current")?;
    let legacy = home
        .join("data")
        .join("bots")
        .join(bot_id)
        .join("state.sqlite");
    let db = Database::connect(
        sqlite_file_options(&legacy, SqliteFileMode::Create, |options| options).await?,
    )
    .await?;
    db.execute_unprepared("CREATE TABLE thread_bindings(thread_id TEXT NOT NULL)")
        .await?;
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        "INSERT INTO thread_bindings VALUES(?)",
        [old.id.clone().into()],
    ))
    .await?;
    db.close().await?;
    let legacy_bytes = tokio::fs::read(&legacy).await?;

    let restored = StudioRuntime::initialize(options(&home)).await?;
    let directory = restored
        .workspaces
        .directory_state
        .read_project_directory()
        .await?;
    assert!(
        directory
            .state
            .value()
            .unwrap()
            .projects
            .iter()
            .all(|entry| entry.id != project.id)
    );
    assert!(restored.thread_snapshot(&old.id).await.is_ok());
    let error = restored.ensure_thread_owner(&old.id).await.unwrap_err();
    assert!(format!("{error:#}").contains("仅供读取历史"));
    restored.shutdown_runtime().await?;
    assert_eq!(tokio::fs::read(&current).await?, original);
    assert_eq!(tokio::fs::read(&legacy).await?, legacy_bytes);
    Ok(())
}

async fn seed(home: &Path) -> Result<StudioPaths> {
    // Prepare the persisted configuration and directories used by startup faults.
    std::fs::create_dir_all(home)?;
    let paths = StudioPaths::resolve(Some(home.to_owned()))?;
    crate::studio::startup::storage_layout::prepare(&paths).await?;
    let store = crate::StudioStore::prepare_database(&paths.database()).await?;
    crate::config::ensure_default_host_builtins_if_fresh(&paths.config_paths())?;
    let mut delta = pl_studio_storage::studio_store::directory::DirectoryDelta::upsert_project(
        pl_studio_storage::studio_store::directory::ProjectDirectoryRecord {
            id: "project-cold".into(),
            kind: crate::WorkspaceKind::Project,
            name: "Cold".into(),
            path: "/tmp/project-cold".into(),
            ssh_alias: None,
            created_at: 1,
            updated_at: 1,
            last_opened_at: None,
            closed: false,
        },
    );
    let (thread_delta, _, _) =
        pl_studio_storage::studio_store::directory::DirectoryDelta::register_session(
            pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                session_id: "cold".into(),
                workspace_id: "project-cold",
                title: "cold",
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                workspace_path: "/tmp/project-cold".into(),
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            },
        );
    delta.session_upserts = thread_delta.session_upserts;
    delta.agent_upserts = thread_delta.agent_upserts;
    store.product().persist_directory_summaries(&delta).await?;
    store.product().close().await?;
    let session = cold_session(&paths)?;
    for (path, bytes) in [
        (home.join("agents/preserved.bin"), b"agent bytes".as_slice()),
        (
            session.resources_dir().join("attachment"),
            b"attachment bytes".as_slice(),
        ),
        (
            home.join("sessions/old/checkpoint"),
            b"old session".as_slice(),
        ),
        (home.join("studio/studio.sqlite"), b"old product".as_slice()),
    ] {
        std::fs::create_dir_all(path.parent().expect("seed parent"))?;
        std::fs::write(path, bytes)?;
    }
    Ok(paths)
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn catalog_v8_migration_and_retired_v5_backup_preserve_directory_data() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("supported-home");
    let paths = seed(&home).await?;
    let store = crate::StudioStore::prepare_database(&paths.database()).await?;
    store
        .product()
        .persist_directory_summaries(
            &pl_studio_storage::studio_store::directory::DirectoryDelta::register_child_agent(
                pl_studio_storage::studio_store::directory::RegisteredChildAgent {
                    agent_id: "synthetic-child".into(),
                    parent_agent_id: "cold".into(),
                    session_id: "cold".into(),
                    role: "worker".into(),
                    title: "Child".into(),
                    frozen_model: Some(crate::NewThreadModelRoute {
                        account_id: "synthetic-account".into(),
                        model_id: "synthetic-model".into(),
                        effort: Some("high".into()),
                    }),
                },
            ),
        )
        .await?;
    store.product().close().await?;

    // Start from a real current catalog, then encode the supported V8 source shape and a
    // V8-only WaitingTool state. The 8 -> 9 migration must preserve identities and model data.
    let current = std::fs::read_to_string(paths.catalog_file())?;
    let mut v8: toml::Value = toml::from_str(&current)?;
    v8["schemaVersion"] = 8.into();
    let child = v8["agents"]
        .as_array_mut()
        .expect("catalog agents")
        .iter_mut()
        .find(|agent| agent["agentId"].as_str() == Some("synthetic-child"))
        .expect("synthetic child");
    child["backend"]["status"] = "waitingTool".into();
    tokio::fs::write(paths.catalog_file(), toml::to_string(&v8)?).await?;

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    assert!(runtime.lifecycle.startup_recovery.is_none());
    let catalog = runtime.store.product().catalog();
    assert_eq!(catalog.sessions().len(), 1);
    assert_eq!(catalog.agents().len(), 2);
    let session = catalog.get_session("cold").expect("original root");
    assert_eq!(session.root_agent_id, "cold");
    let child = catalog
        .get_agent("synthetic-child")
        .expect("original child");
    assert_eq!(child.parent_agent_id.as_deref(), Some("cold"));
    assert_eq!(child.session_id, "cold");
    assert_eq!(
        child.frozen_model().expect("frozen model").model_id,
        "synthetic-model"
    );
    assert!(matches!(
        child.backend,
        crate::AgentBackend::Native {
            status: crate::ThreadStatus::Running,
            ..
        }
    ));
    assert!(
        runtime
            .session_commands
            .domain
            .table()
            .observed_threads()
            .is_empty()
    );
    runtime.shutdown_runtime().await?;
    let upgraded = tokio::fs::read(paths.catalog_file()).await?;
    let upgraded_text = std::str::from_utf8(&upgraded)?;
    let upgraded_doc: toml::Value = toml::from_str(upgraded_text)?;
    assert_eq!(upgraded_doc["schemaVersion"].as_integer(), Some(9));
    let reopened = StudioRuntime::initialize(options(&home)).await?;
    assert!(reopened.lifecycle.startup_recovery.is_none());
    assert_eq!(reopened.store.product().catalog().agents().len(), 2);
    reopened.shutdown_runtime().await?;
    assert_eq!(tokio::fs::read(paths.catalog_file()).await?, upgraded);
    assert!(!home.join("startup-backups").exists());

    // V5 is retired: interactive startup must archive its exact bytes, not import or overwrite it.
    let retired_temp = tempfile::tempdir()?;
    let retired_home = retired_temp.path().join("retired-home");
    let retired_paths = seed(&retired_home).await?;
    let fixture = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/migration-636/catalog-v4.toml"
    ));
    let mut legacy: toml::Table = toml::from_str(fixture)?;
    legacy["schemaVersion"] = 5_i64.into();
    for entry in legacy["entries"].as_array_mut().expect("synthetic entries") {
        let table = entry.as_table_mut().expect("synthetic entry");
        let workspace = table
            .remove("projectId")
            .expect("published project identity");
        table.insert("workspaceId".into(), workspace);
    }
    let retired_original = toml::to_string(&legacy)?;
    tokio::fs::write(retired_paths.catalog_file(), &retired_original).await?;
    let archived = recover_defaults(
        &retired_home,
        &retired_paths.catalog_file(),
        retired_original.as_bytes(),
    )
    .await?;
    assert_eq!(
        std::fs::read(archived.join("data/catalog.toml"))?,
        retired_original.as_bytes()
    );
    Ok(())
}

/// The v2 key had no verifiable credential/query binding. Preserve its exact bytes through a
/// durable load migration and restart rather than claiming those balances belong to today's query.
#[tokio::test]
async fn account_usage_v2_load_migration_preserves_unbound_money_and_survives_restart() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let paths = seed(&home).await?;
    let legacy = r#"{"state":{"kind":"ready","data":{"revision":19,"updatedAt":22,"lastCheckedAt":22,"value":{"configFingerprint":"legacy-inputs","usages":[{"accountId":"legacy-balance","revision":9,"updatedAt":22,"lastOperationId":"legacy-check","state":{"kind":"ready","data":{"data":{"kind":"deepSeekBalance","data":{"is_available":true,"balances":[{"currency":"USD","total_balance":"1.000001","granted_balance":"0.000001","topped_up_balance":"1.000000"},{"currency":"CNY","total_balance":"7.25","granted_balance":"2.00","topped_up_balance":"5.25"}]}}}}}]}}}}"#;
    write_account_usage_settings_fixture(&paths, legacy)?;

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    assert!(runtime.runtime_snapshot().await?.startup_recovery.is_none());
    let upgraded = runtime
        .store
        .load_setting("observed:accountUsage:v2")
        .await?
        .expect("migrated setting");
    let document: serde_json::Value = serde_json::from_str(&upgraded)?;
    assert!(document.get("formatVersion").is_none());
    assert_eq!(document["legacyUnbound"].as_str(), Some(legacy));
    let current_settings: toml::Table =
        toml::from_str(&std::fs::read_to_string(paths.settings_file())?)?;
    assert_eq!(current_settings["schemaVersion"].as_integer(), Some(2));
    assert_eq!(
        runtime
            .store
            .product()
            .read_project("project-cold")
            .await?
            .expect("existing project survived")
            .id,
        "project-cold"
    );
    runtime.shutdown_runtime().await?;

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    assert!(runtime.runtime_snapshot().await?.startup_recovery.is_none());
    assert_eq!(
        runtime
            .store
            .load_setting("observed:accountUsage:v2")
            .await?,
        Some(upgraded)
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn account_usage_future_cache_is_backed_up_before_default_startup() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let paths = seed(&home).await?;
    let future = r#"{"formatVersion":999,"futurePayload":"preserve exactly"}"#;
    let catalog = std::fs::read(paths.catalog_file())?;
    write_account_usage_settings_fixture(&paths, future)?;
    let original_settings = std::fs::read(paths.settings_file())?;
    let archived = recover_defaults(&home, &paths.settings_file(), &original_settings).await?;
    assert_eq!(std::fs::read(archived.join("data/catalog.toml"))?, catalog);
    assert_eq!(
        std::fs::read(archived.join("agents/preserved.bin"))?,
        b"agent bytes"
    );
    Ok(())
}

#[tokio::test]
async fn canonical_toml_document_faults_reject_storage_admission_without_rewriting() -> Result<()> {
    use pl_studio_statistics::ledger::calls::CallsStore;
    for name in ["catalog", "settings", "workspaces"] {
        for (case, bytes) in [
            ("future-version", b"schemaVersion = 99\n".as_slice()),
            ("malformed", b"schemaVersion = [\n".as_slice()),
        ] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let paths = StudioPaths::resolve(Some(home.clone()))?;
            let store = crate::StudioStore::prepare_database(&paths.database()).await?;
            store.product().close().await?;
            // The reopen below runs on an existing installation, which requires both databases.
            CallsStore::prepare_with_bus(&paths.calls_database(), pl_bus::Bus::new())
                .await?
                .close()
                .await?;
            let path = match name {
                "catalog" => paths.catalog_file(),
                "settings" => paths.settings_file(),
                "workspaces" => paths.workspaces_file(),
                _ => unreachable!(),
            };
            std::fs::write(&path, bytes)?;
            let failed = crate::StudioStore::prepare_database(&paths.database()).await;
            let error = match failed {
                Err(error) => error,
                Ok(store) => {
                    store.product().close().await?;
                    panic!("{name} {case}: invalid document was admitted");
                }
            };
            assert_eq!(
                crate::StudioStartupError::input("prepare_storage", error).kind,
                StudioStartupErrorKind::Migration,
                "{name} {case}",
            );
            assert_eq!(std::fs::read(&path)?, bytes, "{name} {case}");
            assert!(!home.join("startup-backups").exists());
        }
    }
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn canonical_document_recovery_preserves_backup_and_is_not_repeated_after_restart()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let paths = seed(&home).await?;
    let original = b"schemaVersion = 99\n";
    std::fs::write(paths.catalog_file(), original)?;
    let archived = recover_defaults(&home, &paths.catalog_file(), original).await?;
    let reopened = StudioRuntime::initialize(options(&home)).await?;
    assert!(reopened.lifecycle.startup_recovery.is_none());
    assert!(reopened.store.product().catalog().sessions().is_empty());
    reopened.shutdown_runtime().await?;
    assert_eq!(std::fs::read(archived.join("data/catalog.toml"))?, original);
    assert_eq!(std::fs::read_dir(home.join("startup-backups"))?.count(), 1);
    assert!(!home.join("startup-recovery.toml").exists());
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn configuration_agent_and_cache_migration_faults_preserve_originals() -> Result<()> {
    for fault in ["config", "agent", "cache"] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let paths = seed(&home).await?;
        let broken = match fault {
            "config" => home.join("config.toml"),
            "agent" => home.join("agents/user.toml"),
            "cache" => {
                write_account_usage_settings_fixture(&paths, "invalid json")?;
                paths.settings_file()
            }
            _ => unreachable!(),
        };
        if fault != "cache" {
            std::fs::create_dir_all(broken.parent().expect("fault parent"))?;
            std::fs::write(&broken, b"invalid persistent data\n")?;
        }
        let original = std::fs::read(&broken)?;
        recover_defaults(&home, &broken, &original)
            .await
            .unwrap_or_else(|error| panic!("{fault}: {error:#}"));
    }
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn unsupported_layout_archives_sources_staging_and_configuration_before_defaults()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    seed(home).await?;
    let journal = home.join("storage-migration.toml");
    let unknown = b"schemaVersion = 99\noperationId = 'future-layout'\n";
    std::fs::write(&journal, unknown)?;
    let materials = [
        "migration-backups/future-layout/v2/history.sqlite-wal",
        "migration-backups/future-layout/current-home/data/staged.bin",
        "modes/custom.toml",
        "mcp/host/unknown.toml",
    ];
    for name in materials {
        let path = home.join(name);
        std::fs::create_dir_all(path.parent().expect("fixture parent"))?;
        std::fs::write(path, name.as_bytes())?;
    }
    let archived = recover_defaults(home, &journal, unknown).await?;
    for name in materials {
        assert_eq!(std::fs::read(archived.join(name))?, name.as_bytes());
    }
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn corrupted_current_storage_is_archived_and_preserves_external_data() -> Result<()> {
    for fault in ["product", "calls"] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let paths = seed(&home).await?;
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace)?;
        std::fs::write(workspace.join("work.txt"), b"user work")?;
        let broken = match fault {
            "product" => paths.database(),
            "calls" => paths.calls_database(),
            _ => unreachable!(),
        };
        std::fs::create_dir_all(broken.parent().expect("fault parent"))?;
        std::fs::write(&broken, b"invalid persistent data\n")?;
        let original = std::fs::read(&broken)?;
        let archived = recover_defaults(&home, &broken, &original).await?;
        assert_eq!(
            std::fs::read(
                archived
                    .join(cold_session(&paths)?.resources_dir().strip_prefix(&home)?)
                    .join("attachment")
            )?,
            b"attachment bytes"
        );
        assert_eq!(
            std::fs::read(archived.join("agents/preserved.bin"))?,
            b"agent bytes"
        );
        assert_eq!(
            std::fs::read(home.join("sessions/old/checkpoint"))?,
            b"old session"
        );
        assert_eq!(
            std::fs::read(home.join("studio/studio.sqlite"))?,
            b"old product"
        );
        assert_eq!(std::fs::read(workspace.join("work.txt"))?, b"user work");
    }
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn known_configuration_migration_and_cold_sessions_survive_initialization() -> Result<()> {
    use pl_studio_statistics::ledger::calls::CallsStore;
    use pl_studio_statistics::ledger::calls::test_support::seed_root_usage;
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let paths = seed(home).await?;
    let frozen_cost = crate::LegacyCostAmount {
        currency: "USD".into(),
        amount: 3.25,
    };
    let calls = CallsStore::open_with_bus(&paths.calls_database(), pl_bus::Bus::new()).await?;
    calls.start().await;
    let mut processed = calls.subscribe_processed_ticket();
    seed_root_usage(&calls, "cold", 7, Some(frozen_cost.clone()))?;
    let ticket = calls.admitted_ticket();
    drop(
        tokio::time::timeout(
            Duration::from_secs(5),
            processed.wait_for(|&watermark| watermark >= ticket),
        )
        .await??,
    );
    calls.close().await?;
    let store = crate::config::ConfigStore::new(
        paths.config_paths(),
        crate::config::test_config_environment(),
    );
    // seed() used today's startup to establish the cold directory. Schema 18
    // predates the separate MCP documents that this fresh startup created.
    // Remove only this TempDir's byte-verified defaults, never unknown documents.
    let host_mcp = paths.config_paths().mcp_host_dir();
    let seeded_mcp = crate::config::McpFileV1::default_host_builtins()
        .into_iter()
        .map(|document| {
            let path = host_mcp.join(crate::config::canonical_mcp_filename(&document.id)?);
            Ok((path, document))
        })
        .collect::<Result<Vec<_>>>()?;
    let expected_paths = seeded_mcp
        .iter()
        .map(|(path, _)| path.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let actual_paths = std::fs::read_dir(&host_mcp)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<std::collections::BTreeSet<_>>>()?;
    assert_eq!(actual_paths, expected_paths, "unexpected seeded MCP files");
    for (path, document) in &seeded_mcp {
        assert!(std::fs::symlink_metadata(path)?.file_type().is_file());
        assert_eq!(std::fs::read(path)?, document.encode()?.as_bytes());
    }
    let migrated_mcp = seeded_mcp
        .into_iter()
        .map(|(path, _)| Ok((path.clone(), std::fs::read(path)?)))
        .collect::<Result<Vec<_>>>()?;
    let mut config = crate::config::StudioConfig::default_config().expect("bundled defaults");
    config.instructions.user = "preserved user instructions".into();
    store.save(&config)?;
    let mut value: toml::Value =
        toml::from_str(&std::fs::read_to_string(home.join("config.toml"))?)?;
    value["schema_version"] = 34.into();
    std::fs::write(home.join("config.toml"), toml::to_string(&value)?)?;
    let cold = cold_session(&paths)?.history_database();
    std::fs::write(&cold, b"intentionally invalid cold history")?;
    let runtime = StudioRuntime::initialize(options(home)).await?;
    assert!(runtime.lifecycle.startup_recovery.is_none());
    assert_eq!(
        runtime.config_runtime.read()?.config.schema_version,
        crate::config::STUDIO_CONFIG_SCHEMA_VERSION
    );
    assert_eq!(
        runtime.config_runtime.read()?.config.instructions.user,
        config.instructions.user
    );
    assert_eq!(std::fs::read(cold)?, b"intentionally invalid cold history");
    assert!(!home.join("startup-backups").exists());
    runtime.shutdown_runtime().await?;
    for (path, expected) in &migrated_mcp {
        assert_eq!(std::fs::read(path)?, *expected);
    }
    for _ in 0..2 {
        let calls = CallsStore::open_with_bus(&paths.calls_database(), pl_bus::Bus::new()).await?;
        let rollups = calls.session_cost_rollups().await?;
        assert_eq!(rollups.len(), 1);
        assert_eq!(rollups[0].session_id, "cold");
        assert!(rollups[0].costs.actual.amounts.is_empty());
        assert_eq!(
            rollups[0].costs.standard.amounts[0].currency.as_str(),
            frozen_cost.currency
        );
        assert_eq!(
            rollups[0].costs.standard.amounts[0]
                .known_amount
                .normalize()
                .to_string(),
            "3.25"
        );
        calls.close().await?;
        let reopened = StudioRuntime::initialize(options(home)).await?;
        assert!(reopened.lifecycle.startup_recovery.is_none());
        reopened.shutdown_runtime().await?;
        for (path, expected) in &migrated_mcp {
            assert_eq!(std::fs::read(path)?, *expected);
        }
    }
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn retired_configuration_schema_is_archived_without_import() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let paths = seed(home).await?;
    let mut config = crate::StudioConfig::default_config()?;
    config.instructions.user = "retired schema must not be imported".into();
    crate::config::ConfigStore::new(
        paths.config_paths(),
        crate::config::test_config_environment(),
    )
    .save(&config)?;
    let config_paths = paths.config_paths();
    let path = config_paths.config_file();
    let mut value: toml::Value = toml::from_str(&std::fs::read_to_string(path)?)?;
    value["schema_version"] = 18.into();
    let original = toml::to_string(&value)?;
    std::fs::write(path, &original)?;

    let archived = recover_defaults(home, path, original.as_bytes()).await?;
    let reopened = crate::config::ConfigStore::new(
        paths.config_paths(),
        crate::config::test_config_environment(),
    )
    .load()?;
    assert_ne!(
        reopened.instructions.user,
        "retired schema must not be imported"
    );
    assert_eq!(
        std::fs::read(archived.join("config.toml"))?,
        original.as_bytes(),
        "retired config must remain byte-for-byte in startup backup"
    );
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn conflicting_model_id_migration_preserves_original_through_startup() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let paths = seed(home).await?;
    let mut config = crate::config::StudioConfig::default_config()?;
    let provider = config
        .models
        .accounts
        .get_mut(&pl_model::config::AccountId::new("deepseek")?)
        .expect("default provider");
    if let pl_model::config::AccountModelCatalogConfig::Bundled {
        additional_models, ..
    } = &mut provider.catalog
    {
        additional_models.push(pl_model::model::ModelDefinition::compatible("current-id").into());
    }
    crate::config::ConfigStore::new(
        paths.config_paths(),
        crate::config::test_config_environment(),
    )
    .save(&config)?;
    let path = home.join("config.toml");
    let mut value: toml::Value = toml::from_str(&std::fs::read_to_string(&path)?)?;
    value["schema_version"] = 21.into();
    value["models"]["accounts"]["deepseek"]["catalog"]["additional_models"][0]
        .as_table_mut()
        .expect("model table")
        .insert("slug".into(), "conflicting-id".into());
    std::fs::write(&path, toml::to_string(&value)?)?;
    let original = std::fs::read(&path)?;
    recover_defaults(home, &path, &original).await?;
    assert_eq!(
        std::fs::read(home.join("sessions/old/checkpoint"))?,
        b"old session"
    );
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn parallel_environment_failure_blocks_reset_and_releases_instance_lock() -> Result<()> {
    use crate::StudioStartupError;
    use crate::studio::startup::input_error;
    use pl_studio_storage::product_database::cleanup_error;
    for kind in [
        std::io::ErrorKind::PermissionDenied,
        std::io::ErrorKind::StorageFull,
        std::io::ErrorKind::ResourceBusy,
        std::io::ErrorKind::WouldBlock,
        std::io::ErrorKind::Other,
    ] {
        assert_eq!(
            StudioStartupError::input(
                "environment",
                input_error(std::io::Error::new(kind, "environment failure"))
            )
            .kind,
            StudioStartupErrorKind::Environment
        );
    }
    assert_eq!(
        StudioStartupError::input(
            "cleanup",
            cleanup_error(input_error(anyhow::anyhow!("damaged input")))
        )
        .kind,
        StudioStartupErrorKind::Environment
    );
    assert_eq!(
        StudioStartupError::input("invariant", anyhow::anyhow!("internal invariant")).kind,
        StudioStartupErrorKind::Internal
    );
    let temp = tempfile::tempdir()?;
    let paths = seed(temp.path()).await?;
    // Configuration has a data error, while storage encounters an environmental path failure.
    std::fs::write(temp.path().join("config.toml"), b"invalid")?;
    std::fs::create_dir(paths.calls_database().with_extension("sqlite-wal"))?;
    let error = StudioRuntime::initialize(options(temp.path()))
        .await
        .err()
        .expect("startup failed");
    assert_eq!(error.kind, StudioStartupErrorKind::Environment);
    assert!(!temp.path().join("startup-backups").exists());
    let _lock = crate::studio::runtime_lock::RuntimeLock::acquire(
        &paths.runtime_lock(),
        StudioHostKind::Test,
    )?;
    assert_eq!(std::fs::read(temp.path().join("config.toml"))?, b"invalid");
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn default_failure_does_not_create_a_second_backup() -> Result<()> {
    let temp = tempfile::tempdir()?;
    seed(temp.path()).await?;
    // An already-authorized recovery operation may predate this layout upgrade. A failed
    // unpublished attempt must resume that operation, never start a second backup/reset.
    crate::studio::startup::StartupBackup::begin(temp.path(), "existing recovery".into())?;
    let home = temp.path().to_owned();
    let observer = Arc::new(move |stage| {
        if stage == StudioStartupStage::Resetting {
            std::fs::write(home.join("config.toml"), b"second failure")
                .expect("inject default failure");
        }
    });
    let error = StudioRuntime::initialize_with_observer(options(temp.path()), observer)
        .await
        .err()
        .expect("default failed");
    assert_eq!(error.kind, StudioStartupErrorKind::Migration);
    assert_eq!(
        std::fs::read_dir(temp.path().join("startup-backups"))?.count(),
        1
    );
    let runtime = StudioRuntime::initialize(options(temp.path())).await?;
    assert!(runtime.lifecycle.startup_recovery.is_some());
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_parallel_preparation_closes_storage_before_releasing_lock() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = seed(temp.path()).await?;
    let (reached, wait) = tokio::sync::oneshot::channel();
    let reached = std::sync::Mutex::new(Some(reached));
    let (release, blocked) = std::sync::mpsc::channel();
    let blocked = std::sync::Mutex::new(blocked);
    let observer = Arc::new(move |stage| {
        if stage == StudioStartupStage::WaitingForSteps {
            if let Some(reached) = reached.lock().expect("notification").take() {
                let _ = reached.send(());
            }
            blocked
                .lock()
                .expect("release")
                .recv()
                .expect("release preparation");
        }
    });
    let task = tokio::spawn(StudioRuntime::initialize_with_observer(
        options(temp.path()),
        observer,
    ));
    wait.await?;
    assert!(
        crate::studio::runtime_lock::RuntimeLock::acquire(
            &paths.runtime_lock(),
            StudioHostKind::Test
        )
        .is_err()
    );
    task.abort();
    let _ = task.await;
    release.send(())?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(lock) = crate::studio::runtime_lock::RuntimeLock::acquire(
                &paths.runtime_lock(),
                StudioHostKind::Test,
            ) {
                return lock;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert!(!temp.path().join("startup-backups").exists());
    // A complete next initialization proves no lingering writer/file lease survives cancellation.
    let runtime = StudioRuntime::initialize(options(temp.path())).await?;
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[cfg(feature = "config-document-migration")]
#[tokio::test]
async fn invalid_mode_files_are_archived_before_default_startup() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let paths = seed(&home).await?;
    let mode_path = home.join("modes/mode.broken.json");
    std::fs::create_dir_all(mode_path.parent().unwrap())?;
    std::fs::write(&mode_path, b"{ broken mode document")?;
    let original = std::fs::read(&mode_path)?;
    std::fs::write(
        home.join("config.toml"),
        toml::to_string_pretty(&crate::config::StudioConfig::default_config()?)?,
    )?;
    let config = std::fs::read(home.join("config.toml"))?;
    let archived = recover_defaults(&home, &mode_path, &original).await?;
    assert_eq!(std::fs::read(archived.join("config.toml"))?, config);
    assert_eq!(
        std::fs::read(
            archived.join(
                cold_session(&paths)?
                    .resources_dir()
                    .join("attachment")
                    .strip_prefix(&home)?
            )
        )?,
        b"attachment bytes"
    );
    assert_eq!(
        std::fs::read(home.join("sessions/old/checkpoint"))?,
        b"old session"
    );
    Ok(())
}

#[tokio::test]
async fn startup_skips_orphaned_agent_close_directory_projection_while_keeping_seals() -> Result<()>
{
    use crate::studio::worktree::worktree_lease::{
        WorktreeLeaseOwner, WorktreeLeaseState, test_support::prepared_child_lease,
    };
    use pl_studio_storage::agent_close::{AgentCloseRecord, OwnedWorktreeBinding};
    use pl_studio_storage::studio_store::directory::{DirectoryDelta, RegisteredChildAgent};
    use pl_studio_storage::workspace_identity::{WorkspaceEndpoint, WorkspaceIdentity};
    use pl_studio_storage::write_behind::ThreadWriteBehindWriter;
    use pl_tool::collaboration::control::AgentWorktreeCleanup;

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let paths = seed(&home).await?;

    let store = crate::StudioStore::prepare_database(&paths.database()).await?;
    // Register one real child in catalog.toml so we prove present agents still project on startup.
    let child_delta = DirectoryDelta::register_child_agent(RegisteredChildAgent {
        agent_id: "present-child".into(),
        parent_agent_id: "cold".into(),
        session_id: "cold".into(),
        role: "worker".into(),
        title: "Present child".into(),
        frozen_model: None,
    });
    store
        .product()
        .persist_directory_summaries(&child_delta)
        .await?;

    store
        .save_agent_close(&AgentCloseRecord {
            agent_id: "present-child".into(),
            parent_id: "cold".into(),
            root_id: "cold".into(),
            workspace_id: "project-cold".into(),
            revision: 1,
            force: false,
            worktree: None,
            git: None,
            execution_closed: true,
            worktree_cleanup: AgentWorktreeCleanup::NotApplicable,
            error: None,
        })
        .await?;

    // Historical/cross-store orphan whose session is absent from catalog.toml (terminal).
    store
        .save_agent_close(&AgentCloseRecord {
            agent_id: "orphan-terminal".into(),
            parent_id: "deleted-root".into(),
            root_id: "deleted-root".into(),
            workspace_id: "project-cold".into(),
            revision: 1,
            force: false,
            worktree: None,
            git: None,
            execution_closed: true,
            worktree_cleanup: AgentWorktreeCleanup::NotApplicable,
            error: None,
        })
        .await?;

    // Orphaned non-terminal close owning a worktree lease in CleanupRequested state.
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo)?;
    let mut lease = prepared_child_lease(&repo, "orphan-pending");
    lease.root_thread_id = "deleted-root".into();
    lease.workspace_id = "project-cold".into();
    let owned_path = crate::agent::worktree::WorktreeManager::allocate_path(
        &repo.join(".anywork/worktrees"),
        &repo,
        "deleted-root",
        &crate::agent::worktree::WorktreeOwnership::Child {
            child_id: "orphan-pending".into(),
        },
    )
    .to_string_lossy()
    .into_owned();
    lease.path = owned_path.clone();
    let identity = WorkspaceIdentity::canonical(WorkspaceEndpoint::Local, owned_path)?;
    let writer = ThreadWriteBehindWriter::new(store.product().clone());
    let lease_owner = WorktreeLeaseOwner::new(writer.clone());
    lease_owner.record_durable(lease.clone()).await?;
    lease.transition(WorktreeLeaseState::CleanupRequested);
    lease_owner.record_durable(lease.clone()).await?;
    writer.shutdown().await?;

    store
        .save_agent_close(&AgentCloseRecord {
            agent_id: "orphan-pending".into(),
            parent_id: "deleted-root".into(),
            root_id: "deleted-root".into(),
            workspace_id: "project-cold".into(),
            revision: 1,
            force: false,
            worktree: Some(OwnedWorktreeBinding { lease, identity }),
            git: None,
            execution_closed: true,
            worktree_cleanup: AgentWorktreeCleanup::Pending,
            error: None,
        })
        .await?;
    store.product().close().await?;

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    assert!(runtime.lifecycle.startup_recovery.is_none());

    let present = runtime
        .store
        .product()
        .catalog()
        .agent_by_thread("present-child")
        .context("present child must remain in catalog")?;
    assert!(present.explicitly_closed);
    assert_eq!(
        present.native_status(),
        Some(pl_studio_protocol::ThreadStatus::Closed)
    );

    // Physical seal for the orphaned pending worktree must remain protected in CleanupRequested
    // rather than being downgraded to Preserved during lease hydration.
    let restored_lease = runtime
        .workspaces
        .worktrees
        .get("orphan-pending")
        .context("orphaned pending lease must be hydrated")?;
    assert_eq!(restored_lease.state, WorktreeLeaseState::CleanupRequested);

    let mut issues = Vec::new();
    runtime
        .session_commands
        .append_agent_close_recovery_issues(&mut issues)
        .await?;
    let issue_ids: Vec<&str> = issues.iter().map(|issue| issue.id.as_str()).collect();
    assert!(
        issue_ids.contains(&"agent-close:orphan-pending"),
        "expected unfinished orphan issue, got {issue_ids:?}"
    );
    assert!(!issue_ids.contains(&"agent-close:orphan-terminal"));
    assert!(!issue_ids.contains(&"agent-close:present-child"));

    runtime.shutdown_runtime().await?;
    Ok(())
}
