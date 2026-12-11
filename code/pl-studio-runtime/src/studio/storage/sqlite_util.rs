#[cfg(test)]
use pl_studio_storage::sqlite_file::preflight_sqlite;

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::Database;

    #[tokio::test]
    async fn healthy_database_passes_without_rewriting_connection_errors() {
        let db = Database::connect("sqlite::memory:")
            .await
            .expect("memory database");
        preflight_sqlite(&db, "integrity check failed")
            .await
            .expect("fresh database is intact");

        db.close_by_ref().await.expect("close memory database");
        let error = preflight_sqlite(&db, "integrity check failed")
            .await
            .expect_err("closed database must fail the pragma");
        assert!(
            error.downcast_ref::<sea_orm::DbErr>().is_some(),
            "connection failure must stay a database error, got {error:?}"
        );
        assert!(
            !error.to_string().contains("integrity check failed"),
            "connection failure must not be rewritten as an integrity result: {error}"
        );
    }
}
