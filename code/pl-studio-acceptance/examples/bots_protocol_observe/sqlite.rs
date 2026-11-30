use anyhow::{Context, Result};
use sea_orm::sqlx::{
    Connection as _, Row,
    sqlite::{SqliteConnectOptions, SqliteConnection},
};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub(crate) struct SendRow {
    pub operation_id: String,
    pub status: String,
}

fn bot_root(home: &Path, bot_id: &str) -> PathBuf {
    home.join("data").join("bots").join(bot_id)
}

pub(crate) async fn observed_directs(home: &Path, bot_id: &str) -> Result<Vec<String>> {
    let path = bot_root(home, bot_id).join("runtime-state.json");
    let snapshot: serde_json::Value = serde_json::from_slice(&tokio::fs::read(path).await?)?;
    Ok(snapshot["state"]["observed_directs"]
        .as_object()
        .context("connector direct observations missing")?
        .keys()
        .cloned()
        .collect())
}

pub(crate) async fn sends(home: &Path, bot_id: &str) -> Result<Vec<SendRow>> {
    query_rows(
        &bot_root(home, bot_id).join("send.sqlite"),
        "SELECT operation_id, status FROM send_operations",
        |row| {
            Ok(SendRow {
                operation_id: row.try_get::<String, _>(0)?,
                status: row.try_get::<String, _>(1)?,
            })
        },
    )
    .await
}

async fn query_rows<T, F>(path: &Path, sql: &'static str, map: F) -> Result<Vec<T>>
where
    F: Fn(&sea_orm::sqlx::sqlite::SqliteRow) -> Result<T>,
{
    let mut connection = connect(path).await?;
    let rows = sea_orm::sqlx::query(sql)
        .fetch_all(&mut connection)
        .await
        .with_context(|| format!("query failed on {}", path.display()))?;
    let mapped = rows.iter().map(map).collect();
    connection
        .close()
        .await
        .with_context(|| format!("failed to close {}", path.display()))?;
    mapped
}

async fn connect(path: &Path) -> Result<SqliteConnection> {
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    SqliteConnection::connect_with(&options)
        .await
        .with_context(|| format!("failed to open {} read-only", path.display()))
}
