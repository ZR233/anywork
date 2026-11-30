use super::*;

pub(crate) const CASE: &str = "connector-session-isolation";
const FIRST: &str = "isolated session before restart";
const SECOND: &str = "isolated session after restart";
const THIRD: &str = "isolated session after reset";

pub(crate) async fn run(session: &mut Session) -> Result<CaseResult> {
    let (bot_id, _) = session.ensure_trusted_direct().await?;
    session.wait_connected(&bot_id).await?;
    let directory = session.http()?.list_threads_page(None, 100).await?;

    execute(session, "om_connector_first", FIRST).await?;
    let original = session_directory(session, &bot_id, DIRECT_CHAT_ID).await?;
    assert_persisted(&original)?;

    session.restart_studio_server().await?;
    session.wait_connected(&bot_id).await?;
    send(session, "om_connector_first", FIRST).await?;
    execute(session, "om_connector_second", SECOND).await?;
    ensure!(
        session.model_executions() == 2,
        "cold duplicate started another model request"
    );
    ensure!(
        original == session_directory(session, &bot_id, DIRECT_CHAT_ID).await?,
        "restart changed the session identity"
    );

    send(session, "om_connector_reset", "/new").await?;
    session.wait_send_text("已开启新会话。").await?;
    execute(session, "om_connector_third", THIRD).await?;
    let replacement = session_directory(session, &bot_id, DIRECT_CHAT_ID).await?;
    ensure!(replacement != original, "/new kept the previous session");
    assert_persisted(&replacement)?;
    assert_persisted(&original)?;
    let after = session.http()?.list_threads_page(None, 100).await?;
    ensure!(
        directory.state.value().is_some() && after.state.value() == directory.state.value(),
        "connector modified the desktop directory"
    );
    Ok(report::passed(
        CASE,
        "Three finalized Feishu cards; isolated Current and History survive restart and /new; desktop thread directory is identical",
    ))
}

pub(super) async fn session_directory(session: &Session, bot: &str, chat: &str) -> Result<PathBuf> {
    let root = session.home.join("data").join("bots").join(bot);
    let state: serde_json::Value =
        serde_json::from_slice(&tokio::fs::read(root.join("runtime-state.json")).await?)?;
    let id = state["state"]["active_sessions"][chat]
        .as_str()
        .context("connector conversation has no persisted session identity")?;
    ensure!(
        id.starts_with("connector-session-")
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
        "invalid connector session identity"
    );
    Ok(root.join("sessions").join(id))
}

fn assert_persisted(root: &Path) -> Result<()> {
    for filename in ["current.json", "history.sqlite"] {
        ensure!(
            root.join(filename).is_file(),
            "isolated {filename} is missing"
        );
    }
    Ok(())
}

async fn execute(session: &Session, message: &str, expected: &str) -> Result<()> {
    send(session, message, expected).await?;
    http::wait_until(http::PREDICATE_TIMEOUT, || async {
        let cards = session.control()?.card_entities().await;
        Ok(cards
            .iter()
            .any(|card| card.content == expected && card.streaming_closed))
    })
    .await
    .with_context(|| format!("missing finalized Feishu card for {expected}"))
}

async fn send(session: &Session, id: &str, text: &str) -> Result<()> {
    session
        .control()?
        .send_event(text_event(
            id,
            DIRECT_CHAT_ID,
            ChatType::P2p,
            SenderKind::User,
            TRUSTED_USER_OPEN_ID,
            text,
            Vec::new(),
        ))
        .await?;
    Ok(())
}

pub(crate) fn model_steps() -> Vec<Step> {
    [FIRST, SECOND, THIRD]
        .into_iter()
        .enumerate()
        .map(|(index, prompt)| {
            Step::prompt(
                Protocol::ResponsesHttp,
                prompt,
                index,
                Reply::Sse(responses_text(
                    prompt,
                    &format!("connector-{index}"),
                    "fixture-model",
                )),
            )
        })
        .collect()
}
