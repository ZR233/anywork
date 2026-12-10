//! Read-only ownership evidence from the retained Bot database, without any platform dependency.
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, QueryResult, Statement,
};

pub(crate) async fn thread_bindings(db: &DatabaseConnection) -> Result<Vec<QueryResult>, DbErr> {
    let schema = sea_orm_migration::SchemaManager::new(db);
    if !schema.has_table("thread_bindings").await? {
        return Ok(Vec::new());
    }
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Sqlite,
        "SELECT thread_id FROM thread_bindings WHERE thread_id<>''",
    ))
    .await
}
