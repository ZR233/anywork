use super::*;

pub(crate) const CASE: &str = "connector-session-isolation";
const FIRST: &str = "isolated session before restart";
const SECOND: &str = "isolated session after restart";
const THIRD: &str = "isolated session after reset";
const STOP: &str = "正在生成时停用连接器";
const STOP_PREVIEW: &str = "尚未完成的答复";
const PREVIEW: &str = "准备记录会话笔记";
const NOTE: &str = "connector-isolation-note";
const ATTACHMENT_ID: &str = "om_connector_attachment";
const ATTACHMENT_KEY: &str = "file_fixture_connector_649";
const ATTACHMENT_NAME: &str = "connector-evidence.txt";
const ATTACHMENT_BYTES: &[u8] = b"fixture connector original bytes\n";
const ATTACHMENT_REPLY: &str = "附件已验证";

fn attachment_id() -> String {
    let digest = any_agent::context::content_hash(ATTACHMENT_BYTES);
    format!(
        "pl.studio.resource:{}",
        digest.trim_start_matches("sha256:")
    )
}

fn first_reply_stage() -> &'static pl_provider_fixture::ReplyStage {
    static STAGE: std::sync::OnceLock<pl_provider_fixture::ReplyStage> = std::sync::OnceLock::new();
    STAGE.get_or_init(pl_provider_fixture::ReplyStage::new)
}

fn stop_stage() -> &'static pl_provider_fixture::ReplyStage {
    static STAGE: std::sync::OnceLock<pl_provider_fixture::ReplyStage> = std::sync::OnceLock::new();
    STAGE.get_or_init(pl_provider_fixture::ReplyStage::new)
}

pub(crate) async fn run(session: &mut Session) -> Result<CaseResult> {
    let (bot_id, _) = session.ensure_trusted_direct().await?;
    session.wait_connected(&bot_id).await?;
    let directory = session.http()?.list_threads_page(None, 100).await?;

    let acks = session.ack_count().await?;
    send(session, "om_connector_first", FIRST).await?;
    session.wait_ack_count(acks + 1).await?;
    http::wait_until(http::PREDICATE_TIMEOUT, || async {
        Ok(session.control()?.card_entities().await.iter().any(|card| {
            card.content == PREVIEW && card.sent_message_id.is_some() && !card.streaming_closed
        }))
    })
    .await?;
    first_reply_stage().release();
    session.wait_finalized_cards(FIRST, 1).await?;
    let report = session.control()?.snapshot_report().await;
    let card = report
        .card_entities
        .iter()
        .find(|card| card.content == FIRST)
        .context("missing finalized card identity")?;
    let operations = report
        .cards
        .iter()
        .filter(|op| op.card_id == card.card_id && op.accepted)
        .collect::<Vec<_>>();
    ensure!(
        operations
            .iter()
            .any(|op| op.content.as_deref() == Some("正在处理工具结果…")),
        "tool-bearing step did not reset the streamed preview"
    );
    ensure!(
        operations
            .iter()
            .filter_map(|op| op.sequence.zip(op.uuid.as_ref()))
            .count()
            >= 2,
        "expected sequenced updates and final close"
    );
    let times = operations
        .iter()
        .filter(|op| op.sequence.is_some())
        .map(|op| op.unix_millis)
        .collect::<Vec<_>>();
    ensure!(
        times
            .windows(2)
            .all(|pair| pair[1].saturating_sub(pair[0]) >= 180),
        "CardKit sequenced updates exceeded the configured rate"
    );
    ensure!(
        card.entity_bytes <= 30_000,
        "card exceeded platform size limit"
    );
    let original = session_directory(session, &bot_id, DIRECT_CHAT_ID).await?;
    assert_persisted(&original)?;

    session.restart_studio_server().await?;
    session.wait_connected(&bot_id).await?;
    send(session, "om_connector_first", FIRST).await?;
    execute(session, "om_connector_second", SECOND).await?;
    ensure!(
        session.model_attempts() == 6 && session.model_executions() == 6,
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
    attachment_roundtrip(session).await?;

    send(session, "om_connector_disable", STOP).await?;
    http::wait_until(http::PREDICATE_TIMEOUT, || async {
        Ok(session.control()?.card_entities().await.iter().any(|card| {
            card.content == STOP_PREVIEW && card.sent_message_id.is_some() && !card.streaming_closed
        }))
    })
    .await?;
    let config = session.bot(&bot_id).await?;
    session
        .http()?
        .set_enabled(&SetBotEnabledRequest {
            operation_id: "observe-disable-during-turn".into(),
            bot_id: bot_id.clone(),
            expected_config_revision: config.config_revision,
            enabled: false,
        })
        .await?;
    ensure!(
        matches!(
            session.bot(&bot_id).await?.connection,
            BotConnectionState::Disabled
        ),
        "disable did not settle the connection"
    );
    let cards = session.control()?.card_entities().await;
    ensure!(
        cards
            .iter()
            .any(|card| card.content == STOP_PREVIEW && card.streaming_closed),
        "disable returned before the parked card and turn settled"
    );
    let current = tokio::fs::read(replacement.join("current.json")).await?;
    let current: serde_json::Value = serde_json::from_slice(&current)?;
    ensure!(
        current["state"]["execution"]["kind"] != "running",
        "disabled session kept a running execution"
    );
    Ok(report::passed(
        CASE,
        "Three finalized cards with staged preview/reset; isolated Current, History and session note survive restart, cold duplicate and /new; desktop directory unchanged; exact attachment round-trip; disable drains the parked turn",
    ))
}

async fn attachment_roundtrip(session: &Session) -> Result<()> {
    let control = session.control()?;
    control
        .add_message_resource(
            ATTACHMENT_ID,
            ATTACHMENT_KEY,
            "file",
            ATTACHMENT_BYTES.to_vec(),
        )
        .await;
    let mut event = pl_provider_fixture::feishu::trusted_direct(ATTACHMENT_ID, "");
    event.body = pl_provider_fixture::feishu::EventBody::Unsupported {
        message_type: "file".into(),
        content: serde_json::json!({"file_key": ATTACHMENT_KEY, "file_name": ATTACHMENT_NAME})
            .to_string(),
    };
    control.send_event(event).await?;
    session.wait_finalized_cards(ATTACHMENT_REPLY, 1).await?;
    let report = control.snapshot_report().await;
    ensure!(
        report
            .calls
            .iter()
            .any(|call| call.accepted && call.kind == Some(CallKind::MessageResourceDownload)),
        "the production transport did not download the original attachment"
    );
    let expected = any_agent::context::content_hash(ATTACHMENT_BYTES);
    let upload = report
        .calls
        .iter()
        .find(|call| call.accepted && call.kind == Some(CallKind::FileUpload))
        .and_then(|call| call.send_body.as_ref())
        .context("show_files did not upload a file")?;
    ensure!(
        upload["sha256"] == expected.trim_start_matches("sha256:"),
        "uploaded bytes changed"
    );
    ensure!(
        report.calls.iter().any(|call| {
            call.accepted
                && call.msg_type.as_deref() == Some("file")
                && call.assigned_message_id.is_some()
        }),
        "Feishu had no delivered file message"
    );
    Ok(())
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
    use pl_provider_fixture::{
        RealtimeToolCall, responses_text_and_tool_calls_staged, responses_tool_calls,
    };
    let protocol = Protocol::ResponsesHttp;
    let model = "fixture-model";
    let discovery = |call_id, id| RealtimeToolCall {
        item_id: call_id,
        call_id,
        name: "discover_tools",
        arguments: serde_json::json!({"op":"details","ids": [id]}).to_string(),
    };
    let (before, after) = responses_text_and_tool_calls_staged(
        PREVIEW,
        "connector-preview",
        model,
        &[discovery("select-writer", "write_session_note")],
    );
    let write = RealtimeToolCall {
        item_id: "write-note",
        call_id: "write-note",
        name: "write_session_note",
        arguments: serde_json::json!({"content": NOTE, "expectedRevision": 0}).to_string(),
    };
    let read = RealtimeToolCall {
        item_id: "read-note",
        call_id: "read-note",
        name: "read_session_note",
        arguments: "{}".into(),
    };
    let show_file = RealtimeToolCall {
        item_id: "show-original",
        call_id: "show-original",
        name: "show_files",
        arguments: serde_json::json!({
            "files": [{"kind": "attachment", "attachmentId": attachment_id()}]
        })
        .to_string(),
    }
    .program("show_files");
    let (stop_before, stop_after) = pl_provider_fixture::responses_authoritative_final(
        STOP_PREVIEW,
        STOP,
        "connector-disable",
        model,
    );
    vec![
        Step::prompt(protocol, FIRST, 0, first_reply_stage().gated(before, after)),
        Step::prompt(
            protocol,
            FIRST,
            1,
            Reply::Sse(responses_tool_calls("connector-write", model, &[write])),
        ),
        Step::tool_output(
            protocol,
            "write-note",
            "written",
            2,
            Reply::Sse(responses_text(FIRST, "connector-first", model)),
        ),
        Step::prompt(
            protocol,
            SECOND,
            3,
            Reply::Sse(responses_tool_calls(
                "connector-select-reader",
                model,
                &[discovery("select-reader", "read_session_note")],
            )),
        ),
        Step::prompt(
            protocol,
            SECOND,
            4,
            Reply::Sse(responses_tool_calls("connector-read", model, &[read])),
        ),
        Step::tool_output(
            protocol,
            "read-note",
            NOTE,
            5,
            Reply::Sse(responses_text(SECOND, "connector-second", model)),
        ),
        Step::prompt(
            protocol,
            THIRD,
            6,
            Reply::Sse(responses_text(THIRD, "connector-third", model)),
        ),
        Step {
            protocol,
            request: pl_provider_fixture::RequestMatch::PromptIdentity {
                prefix: "飞书附件已保存到本会话的工作区。请使用文件工具读取原件：".into(),
                suffix: format!("。资源标识：{}", attachment_id()),
                step: 7,
            },
            reply: Reply::Sse(responses_tool_calls(
                "connector-attachment-select",
                model,
                &[discovery("select-show-files", "show_files")],
            )),
            optional: false,
        },
        Step::tool_output(
            protocol,
            "select-show-files",
            "show_files",
            8,
            Reply::Sse(responses_tool_calls(
                "connector-attachment-show",
                model,
                &[show_file],
            )),
        ),
        Step::tool_output(
            protocol,
            "show-original",
            attachment_id(),
            9,
            Reply::Sse(responses_text(
                ATTACHMENT_REPLY,
                "connector-attachment-final",
                model,
            )),
        ),
        Step::prompt(
            protocol,
            STOP,
            10,
            stop_stage().gated(stop_before, stop_after),
        ),
    ]
}
