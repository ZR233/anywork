//! Current `data/` layout validation and fail-closed legacy `v2/` isolation.
//!
//! Legacy `v2` / `studio/v2` layout migration is retired. Any pre-existing `v2/`, `studio/v2/`,
//! unfinished `storage-migration.toml`, or unversioned `data/` without `layout.toml` is rejected
//! fail-closed while preserving all files untouched.

use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::studio::paths::StudioPaths;
use crate::studio::store::{SessionLayoutMigrationFailed, StudioStore};
use pl_studio_storage::session_layout;

const JOURNAL: &str = "storage-migration.toml";
const LEGACY_ROOTS: [&str; 2] = ["v2", "studio/v2"];
const LAYOUT_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Layout {
    schema_version: u32,
    operation_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Preserving,
    Building,
    Publishing,
    Completed,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JournalHeader {
    schema_version: u32,
    operation_id: String,
    phase: Phase,
}

/// Must run while the runtime lock is held, after startup recovery and before config/cache opening.
pub(crate) async fn prepare(paths: &StudioPaths) -> Result<()> {
    prepare_inner(paths)
        .await
        .map_err(|source| anyhow::Error::new(SessionLayoutMigrationFailed { source }))
}

async fn prepare_inner(paths: &StudioPaths) -> Result<()> {
    session_layout::safe_path(paths, &paths.layout_file()).await?;
    let journal_path = paths.home().join(JOURNAL);
    session_layout::safe_path(paths, &journal_path).await?;
    let journal = optional_text(&journal_path).await?;
    if let Some(content) = optional_text(&paths.layout_file()).await? {
        return validate_published(paths, &content, journal.as_deref()).await;
    }

    ensure!(
        journal.is_none(),
        "unfinished legacy layout migration in {} requires upgrading through an earlier release; original files preserved",
        paths.home().display()
    );
    for legacy in LEGACY_ROOTS {
        let path = paths.home().join(legacy);
        session_layout::safe_path(paths, &path).await?;
        ensure!(
            !path.try_exists()?,
            "legacy layout directory `{legacy}` requires upgrading through an earlier release; original files preserved"
        );
    }
    ensure!(
        !paths.data_dir().try_exists()?,
        "current data root has no authoritative layout marker; preserving it"
    );

    let operation_id = crate::studio::ids::new_id("layout");
    let staging_parent = paths.home().join(".layout-init").join(&operation_id);
    let stage = StudioPaths::from_home(staging_parent);
    session_layout::safe_path(paths, stage.data_dir()).await?;
    tokio::fs::create_dir_all(stage.data_dir()).await?;
    let store = StudioStore::prepare_fresh_layout(&stage.database()).await?;
    // Publish a complete layout. Statistics owns its database separately, but a reopened
    // layout requires both databases. No writer or statistics service starts in staging.
    let calls_result = async {
        let staging_bus = pl_bus::Bus::new();
        let calls = pl_studio_statistics::ledger::calls::CallsStore::prepare_with_bus(
            &stage.calls_database(),
            staging_bus.clone(),
        )
        .await?;
        let close = calls.close().await;
        staging_bus.close();
        close?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let product_close = store.product().close().await;
    if let Err(error) = calls_result {
        return Err(match product_close {
            Ok(()) => error,
            Err(cleanup) => {
                pl_studio_storage::product_database::cleanup_error(cleanup).context(error)
            }
        });
    }
    product_close?;
    persist(
        &stage.layout_file(),
        &Layout {
            schema_version: LAYOUT_SCHEMA_VERSION,
            operation_id,
        },
    )
    .await?;
    managed_move(stage.data_dir(), paths.data_dir()).await?;
    let _ = tokio::fs::remove_dir_all(paths.home().join(".layout-init")).await;
    Ok(())
}

async fn validate_published(
    paths: &StudioPaths,
    content: &str,
    journal: Option<&str>,
) -> Result<()> {
    let layout: Layout = toml::from_str(content).context("invalid current layout marker")?;
    ensure!(
        layout.schema_version == LAYOUT_SCHEMA_VERSION && valid_id(&layout.operation_id),
        "unsupported current data layout (schemaVersion={})",
        layout.schema_version
    );
    for path in [
        paths.database(),
        paths.catalog_file(),
        paths.settings_file(),
        paths.workspaces_file(),
        paths.calls_database(),
    ] {
        session_layout::safe_path(paths, &path).await?;
        ensure!(
            tokio::fs::metadata(&path)
                .await
                .context("current authoritative storage file is missing")?
                .is_file(),
            "invalid current storage file"
        );
    }
    if let Some(content) = journal {
        let record = decode_journal(content)?;
        ensure!(
            record.operation_id == layout.operation_id && record.phase == Phase::Completed,
            "layout marker conflicts with unfinished migration journal"
        );
    }
    Ok(())
}

fn decode_journal(content: &str) -> Result<JournalHeader> {
    let record: JournalHeader = toml::from_str(content)
        .context("invalid storage migration journal; preserving source and target")?;
    ensure!(
        record.schema_version == 1 && valid_id(&record.operation_id),
        "unsupported storage migration journal"
    );
    Ok(record)
}

pub(crate) fn incomplete_operation(path: &Path) -> Result<bool> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(decode_journal(&content)?.phase != Phase::Completed),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn valid_id(id: &str) -> bool {
    id.starts_with("layout-")
        && id.len() > 7
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

async fn optional_text(path: &Path) -> Result<Option<String>> {
    match tokio::fs::read_to_string(path).await {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

async fn persist(path: &Path, record: &impl Serialize) -> Result<()> {
    session_layout::write_manifest(path, &toml::to_string_pretty(record)?).await
}

async fn managed_move(source: &Path, target: &Path) -> Result<()> {
    let (source, target) = (source.to_owned(), target.to_owned());
    tokio::task::spawn_blocking(move || -> Result<()> {
        std::fs::create_dir_all(target.parent().context("migration target has no parent")?)?;
        pl_tool::workspace::move_owned_path(&source, &target)?;
        Ok(())
    })
    .await??;
    Ok(())
}

#[cfg(test)]
mod tests;
