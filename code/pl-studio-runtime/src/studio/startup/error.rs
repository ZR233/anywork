use sea_orm::{DbErr, RuntimeErr, SqlxError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudioStartupErrorKind {
    Configuration,
    RecoveryRequired,
    PersistentData,
    Migration,
    Environment,
    Cancelled,
    Internal,
}

/// The home has a pending recovery, but this startup cannot resume it.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(
    feature = "config-document-migration",
    error(
        "unfinished startup recovery; use a host that supports interactive startup recovery; original materials preserved"
    )
)]
#[cfg_attr(
    not(feature = "config-document-migration"),
    error(
        "unfinished startup recovery; use a full build on a host that supports interactive startup recovery; original materials preserved"
    )
)]
pub(crate) struct PendingStartupRecovery;

/// A startup step failed before the runtime was published. Its source retains the original cause.
#[derive(Debug, thiserror::Error)]
#[error("Studio startup step {step} failed ({kind:?})")]
pub struct StudioStartupError {
    pub step: &'static str,
    pub kind: StudioStartupErrorKind,
    #[source]
    source: anyhow::Error,
}

impl StudioStartupError {
    pub(crate) fn new(
        step: &'static str,
        kind: StudioStartupErrorKind,
        source: impl Into<anyhow::Error>,
    ) -> Self {
        Self {
            step,
            kind,
            source: source.into(),
        }
    }

    pub(crate) fn input(step: &'static str, source: impl Into<anyhow::Error>) -> Self {
        let source = source.into();
        let kind = if source.chain().any(|cause| {
            matches!(
                cause.downcast_ref::<crate::ConfigRuntimeError>(),
                Some(crate::ConfigRuntimeError::MaintenanceRequired(_))
            )
        }) {
            StudioStartupErrorKind::RecoveryRequired
        } else if source.chain().any(|cause| {
            matches!(
                cause.downcast_ref::<crate::ConfigRuntimeError>(),
                Some(crate::ConfigRuntimeError::RequiredConfiguration { .. })
            )
        }) {
            StudioStartupErrorKind::Configuration
        } else if has_document_chain_error(&source) {
            StudioStartupErrorKind::Internal
        } else if has_environment_error(&source) {
            StudioStartupErrorKind::Environment
        } else if is_storage_migration(&source) {
            StudioStartupErrorKind::Migration
        } else if is_bundled_agent_error(&source) {
            StudioStartupErrorKind::Internal
        } else if source.chain().any(|cause| {
            matches!(
                cause.downcast_ref::<crate::ConfigRuntimeError>(),
                Some(
                    crate::ConfigRuntimeError::Migration(_)
                        | crate::ConfigRuntimeError::ModeDefinitions(_)
                )
            )
        }) {
            StudioStartupErrorKind::Migration
        } else if is_data_error(&source) {
            StudioStartupErrorKind::PersistentData
        } else {
            StudioStartupErrorKind::Internal
        };
        Self::new(step, kind, source)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("invalid persistent data: {0}")]
struct PersistentDataError(String);

/// Domain context around the official migrator error; the original cause remains in the chain.
#[derive(Debug, thiserror::Error)]
#[error("{storage} SQLite migration step {step} failed; existing data preserved")]
struct StorageMigrationFailed {
    storage: &'static str,
    step: String,
}

pub(crate) fn migration_error(
    storage: &'static str,
    step: impl Into<String>,
    error: impl Into<anyhow::Error>,
) -> anyhow::Error {
    error.into().context(StorageMigrationFailed {
        storage,
        step: step.into(),
    })
}

pub(crate) fn data_error(error: impl Into<anyhow::Error>) -> anyhow::Error {
    let error = error.into();
    let message = error.to_string();
    error.context(PersistentDataError(message))
}

#[derive(Debug, thiserror::Error)]
#[error("startup resource cleanup failed")]
struct CleanupFailure;

pub(crate) fn cleanup_error(error: impl Into<anyhow::Error>) -> anyhow::Error {
    error.into().context(CleanupFailure)
}

/// Mark errors originating in a decoder/validator, while preserving access failures.
pub(crate) fn input_error(error: impl Into<anyhow::Error>) -> anyhow::Error {
    let error = error.into();
    if is_bundled_agent_error(&error)
        || has_document_chain_error(&error)
        || is_storage_migration(&error)
        || has_environment_error(&error)
    {
        error
    } else {
        data_error(error)
    }
}

fn is_bundled_agent_error(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<crate::ConfigRuntimeError>()
            .is_some_and(|error| matches!(error, crate::ConfigRuntimeError::BundledAgentCatalog(_)))
    })
}

fn has_document_chain_error(error: &anyhow::Error) -> bool {
    error.is::<crate::toml_schema::DocumentChainInvalid>()
        || error
            .chain()
            .any(|cause| cause.is::<crate::toml_schema::DocumentChainInvalid>())
}

fn is_session_layout_migration(error: &anyhow::Error) -> bool {
    error.is::<crate::studio::store::SessionLayoutMigrationFailed>()
        || error.is::<crate::studio::worktree::worktree_lease::WorktreeLeaseMigrationFailed>()
        || error
            .chain()
            .any(|cause| cause.is::<crate::studio::store::SessionLayoutMigrationFailed>())
}

fn is_storage_migration(error: &anyhow::Error) -> bool {
    error.is::<crate::toml_schema::DocumentMigrationFailed>()
        || error.is::<StorageMigrationFailed>()
        || error
            .chain()
            .any(|cause| cause.is::<crate::studio::AccountUsageCacheMigrationError>())
        || is_session_layout_migration(error)
        || error.chain().any(|cause| {
            cause.is::<StorageMigrationFailed>()
                || matches!(
                    cause.downcast_ref::<crate::StudioDatabaseError>(),
                    Some(crate::StudioDatabaseError::UnsupportedSchema { .. })
                )
        })
}

fn is_data_error(error: &anyhow::Error) -> bool {
    if is_storage_migration(error) || has_environment_error(error) {
        return false;
    }
    error.is::<PersistentDataError>()
        || error.chain().any(|cause| {
            cause.is::<crate::StudioDatabaseError>()
                || cause.is::<toml::de::Error>()
                || cause.is::<serde_json::Error>()
                || cause.is::<std::str::Utf8Error>()
                || cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::InvalidData)
                || cause.downcast_ref::<DbErr>().is_some_and(sqlite_data_error)
        })
}

fn has_environment_error(error: &anyhow::Error) -> bool {
    let storage_migration = is_storage_migration(error);
    error.is::<CleanupFailure>()
        || error.chain().any(|cause| {
            cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() != std::io::ErrorKind::InvalidData)
                || cause.downcast_ref::<crate::PureError>().is_some_and(|error| {
                    matches!(error, crate::PureError::Io(io) if io.kind() != std::io::ErrorKind::InvalidData)
                })
                || cause
                    .downcast_ref::<DbErr>()
                    .is_some_and(|error| {
                        !sqlite_data_error(error)
                            && !(storage_migration && sqlite_constraint_error(error))
                    })
        })
}

fn sqlite_constraint_error(error: &DbErr) -> bool {
    match error {
        DbErr::Conn(RuntimeErr::SqlxError(error))
        | DbErr::Exec(RuntimeErr::SqlxError(error))
        | DbErr::Query(RuntimeErr::SqlxError(error)) => match error.as_ref() {
            SqlxError::Database(error) => error
                .code()
                .as_deref()
                .and_then(|code| code.parse::<i32>().ok())
                .is_some_and(|code| code & 0xff == 19),
            _ => false,
        },
        _ => false,
    }
}

fn sqlite_data_error(error: &DbErr) -> bool {
    match error {
        DbErr::Conn(RuntimeErr::SqlxError(error))
        | DbErr::Exec(RuntimeErr::SqlxError(error))
        | DbErr::Query(RuntimeErr::SqlxError(error)) => match error.as_ref() {
            SqlxError::Database(error) => error
                .code()
                .as_deref()
                .and_then(|code| code.parse::<i32>().ok())
                .is_some_and(|code| matches!(code & 0xff, 11 | 26)),
            SqlxError::ColumnDecode { .. } | SqlxError::Decode(_) => true,
            _ => false,
        },
        DbErr::Type(_) | DbErr::Json(_) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{ConnectOptions, ConnectionTrait, Database};
    use std::path::Path;

    #[test]
    fn document_errors_retain_migration_classification() {
        let error = crate::toml_schema::migration_error(
            Path::new("catalog.toml"),
            "catalog",
            Some(5),
            4,
            "admission",
            anyhow::anyhow!("unsupported document schema"),
        );
        let error = input_error(data_error(error));
        assert_eq!(
            StudioStartupError::input("catalog", error).kind,
            StudioStartupErrorKind::Migration
        );
    }

    #[test]
    fn document_context_preserves_environment_and_internal_classification() {
        let error = crate::toml_schema::migration_error(
            Path::new("settings.toml"),
            "settings",
            Some(1),
            2,
            "commit",
            std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        );
        assert_eq!(
            StudioStartupError::input("settings", input_error(error)).kind,
            StudioStartupErrorKind::Environment
        );
        let error = crate::ConfigRuntimeError::Migration(crate::toml_schema::chain_error(
            "settings",
            anyhow::anyhow!("bad path"),
        ));
        assert_eq!(
            StudioStartupError::input("settings", input_error(error)).kind,
            StudioStartupErrorKind::Internal
        );
    }

    #[tokio::test]
    async fn named_storage_constraint_rejection_keeps_migration_without_hiding_read_only_errors()
    -> anyhow::Result<()> {
        let mut options = ConnectOptions::new("sqlite::memory:");
        options.max_connections(1);
        let database = Database::connect(options).await?;
        database
            .execute_unprepared("CREATE TABLE guarded_input (value INTEGER CHECK (value > 0))")
            .await?;

        let unscoped = database
            .execute_unprepared("INSERT INTO guarded_input VALUES (0)")
            .await
            .expect_err("the actual SQLite CHECK constraint must reject the value");
        assert!(sqlite_constraint_error(&unscoped));
        assert_eq!(
            StudioStartupError::input("history", unscoped).kind,
            StudioStartupErrorKind::Environment,
            "an unscoped database constraint must not acquire migration recovery authority"
        );

        let rejected = database
            .execute_unprepared("INSERT INTO guarded_input VALUES (0)")
            .await
            .expect_err("the same input still violates the target schema");
        assert_eq!(
            StudioStartupError::input(
                "history",
                migration_error("history", "guarded input conversion", rejected),
            )
            .kind,
            StudioStartupErrorKind::Migration
        );

        database
            .execute_unprepared("PRAGMA query_only = ON")
            .await?;
        let read_only = database
            .execute_unprepared("INSERT INTO guarded_input VALUES (1)")
            .await
            .expect_err("the actual query-only connection must reject the valid write");
        assert!(!sqlite_constraint_error(&read_only));
        assert_eq!(
            StudioStartupError::input(
                "history",
                migration_error("history", "guarded input conversion", read_only),
            )
            .kind,
            StudioStartupErrorKind::Environment,
            "a migration marker must not hide a real database access failure"
        );
        database.close().await?;
        Ok(())
    }
}
