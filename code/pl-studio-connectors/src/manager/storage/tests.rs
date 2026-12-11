#[tokio::test]
async fn runtime_state_survives_reopen_and_empty_observation_keeps_known_name() -> anyhow::Result<()>
{
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("state.sqlite");
    let store = crate::bot_store::test_store(path.clone());
    store
        .runtime_state
        .observe_direct("direct", Some("ou_first"), Some("用户甲"))
        .await?;
    store
        .runtime_state
        .observe_direct("direct", Some(""), Some(""))
        .await?;

    let direct = store.runtime_state.list_observed_directs().await?;
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].open_id, None);
    assert_eq!(direct[0].name.as_deref(), Some("用户甲"));

    drop(store);
    let reopened = crate::bot_store::test_store(path);
    let direct = reopened.runtime_state.list_observed_directs().await?;
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].chat_id, "direct");
    assert_eq!(direct[0].name.as_deref(), Some("用户甲"));
    Ok(())
}
