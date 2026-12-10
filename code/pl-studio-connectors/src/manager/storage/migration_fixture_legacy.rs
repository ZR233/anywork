use super::*;

#[tokio::test]
async fn pairings_and_observed_directs_migrate_once_without_rewriting_legacy_ledger()
-> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("state.sqlite");
    let options = sqlite_file_options(&path, SqliteFileMode::Create, |options| options).await?;
    let legacy = Database::connect(options).await?;
    legacy.execute_unprepared(
        "CREATE TABLE pairing_requests(request_id TEXT, open_id TEXT, display_name TEXT, created_at INTEGER);
         CREATE TABLE observed_directs(chat_id TEXT, open_id TEXT, name TEXT, last_observed_at INTEGER);"
    ).await?;
    legacy
        .execute_raw(statement(
            "INSERT INTO pairing_requests VALUES('first','ou_first','用户甲',?)",
            vec![unix_seconds().into()],
        ))
        .await?;
    legacy
        .execute_unprepared("INSERT INTO observed_directs VALUES('direct','ou_first','用户甲',42)")
        .await?;
    legacy.close().await?;
    let original = tokio::fs::read(&path).await?;

    let store = BotStateStore::new(directory.path().join("send.sqlite"));
    let pairings = store.list_pairings().await?;
    assert_eq!(pairings.len(), 1);
    assert_eq!(pairings[0].request_id, "first");
    assert_eq!(pairings[0].display_name.as_deref(), Some("用户甲"));
    let directs = store.list_observed_directs().await?;
    assert_eq!(directs.len(), 1);
    assert_eq!(directs[0].open_id.as_deref(), Some("ou_first"));
    assert_eq!(directs[0].last_observed_at, 42);

    store
        .observe_direct("direct", Some("ou_first"), Some(""))
        .await?;
    store.clear_pairing("ou_first").await?;
    drop(store);

    let reopened = BotStateStore::new(directory.path().join("send.sqlite"));
    assert!(reopened.list_pairings().await?.is_empty());
    let directs = reopened.list_observed_directs().await?;
    assert_eq!(directs[0].name.as_deref(), Some("用户甲"));
    assert!(directs[0].last_observed_at > 42);
    assert_eq!(tokio::fs::read(path).await?, original);
    Ok(())
}
