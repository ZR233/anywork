//! Transport failures must survive retries and surface at final verification.
use anyhow::Result;
use pl_provider_fixture::{FixtureServer, Protocol, Reply, ReplyStage, Step};
use reqwest::{Client, StatusCode};
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn rejection_is_not_consumed_or_hidden_by_a_successful_retry() -> Result<()> {
    let expected = json!({"input":[{"type":"function_call_output","call_id":"fixture-id"}]});
    let fixture = FixtureServer::start(vec![Step::exact(
        Protocol::ResponsesHttp,
        expected.clone(),
        Reply::Json(json!({"ok":true})),
    )])
    .await?;
    let url = format!("{}/responses", fixture.base_url());
    let client = Client::new();
    let invalid =
        json!({"input":[{"type":"function_call_output","call_id":{"key":"private-value"}}]});
    assert_eq!(
        client.post(&url).json(&invalid).send().await?.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(fixture.live_status().consumed_steps, 0);
    client
        .post(&url)
        .json(&expected)
        .send()
        .await?
        .error_for_status()?;
    let report = fixture.shutdown().await?;
    assert_eq!(report.consumed_steps, 1);
    let failure = report.verify().unwrap_err().to_string();
    assert!(
        failure.contains("/input/0/call_id expected string, received object"),
        "{failure}"
    );
    assert!(!failure.contains("private-value"));
    Ok(())
}

#[tokio::test]
async fn malformed_requests_are_recorded_even_before_script_selection() -> Result<()> {
    let fixture = FixtureServer::start(vec![]).await?;
    let url = fixture.base_url();
    let client = Client::new();
    for request in [
        client.post(format!("{url}/responses")).body("{"),
        client.get(format!("{url}/responses")),
        client.post(format!("{url}/files")).body("bad multipart"),
        client.post(format!(
            "{url}/models/gemini:streamGenerateContent?key=private-value"
        )),
    ] {
        assert_eq!(request.send().await?.status(), StatusCode::BAD_REQUEST);
    }
    let report = fixture.shutdown().await?;
    let reasons: Vec<_> = report
        .requests
        .iter()
        .filter_map(|r| r.diagnostic.as_ref().map(|d| d.category.as_str()))
        .collect();
    assert_eq!(
        reasons,
        [
            "invalid_json",
            "invalid_websocket_upgrade",
            "invalid_multipart",
            "invalid_gemini_headers_or_query"
        ]
    );
    assert!(!serde_json::to_string(&report.requests)?.contains("private-value"));
    assert!(report.verify().is_err());
    Ok(())
}

#[tokio::test]
async fn consecutive_empty_stages_are_observable_and_shutdown_releases_waiters() -> Result<()> {
    let first = ReplyStage::new();
    let second = ReplyStage::new();
    let reply = ReplyStage::staged(vec![vec![], vec![], vec![]], &[&first, &second]);
    let fixture =
        FixtureServer::start(vec![Step::exact(Protocol::ResponsesHttp, json!({}), reply)]).await?;
    let request = Client::new()
        .post(format!("{}/responses", fixture.base_url()))
        .json(&json!({}));
    let reader = tokio::spawn(async move { request.send().await?.bytes().await });
    tokio::time::timeout(Duration::from_secs(5), async {
        first.wait_reached().await;
        first.release();
        second.wait_reached().await;
        fixture.finish().await?;
        assert!(reader.await??.is_empty());
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn handshake_failure_can_follow_a_skipped_optional_step() -> Result<()> {
    let fixture = FixtureServer::start(vec![
        Step::models(Reply::Json(json!({"data":[]}))).optional(),
        Step::exact(
            Protocol::ResponsesWebSocket,
            serde_json::Value::Null,
            Reply::WebSocketHandshake { status: 429 },
        ),
    ])
    .await?;
    let error = tokio_tungstenite::connect_async(format!("{}/responses", fixture.ws_url()))
        .await
        .unwrap_err();
    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        return Err(error.into());
    };
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    fixture.finish().await?;
    Ok(())
}

#[tokio::test]
async fn adding_a_catalog_step_switches_background_discovery_to_strict_matching() -> Result<()> {
    let mut fixture = FixtureServer::start(Vec::new()).await?;
    let url = format!("{}/models", fixture.base_url());
    let client = Client::new();
    client.get(&url).send().await?.error_for_status()?;
    assert!(fixture.recorded().is_empty());
    fixture.extend_script(vec![Step::models(Reply::JsonStatus {
        status: 503,
        body: json!({}),
    })]);
    assert_eq!(
        client.get(&url).send().await?.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(fixture.finish().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn early_message_while_websocket_is_paused_fails_verification() -> Result<()> {
    use futures::{SinkExt, StreamExt};
    use pl_provider_fixture::WebSocketAction;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_util::sync::CancellationToken;
    let reached = CancellationToken::new();
    let action = WebSocketAction::Barrier {
        reached: reached.clone(),
        release: CancellationToken::new(),
    };
    let fixture = FixtureServer::start(vec![Step::exact(
        Protocol::ResponsesWebSocket,
        json!({}),
        Reply::WebSocketScript(vec![action]),
    )])
    .await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut socket, _) =
            tokio_tungstenite::connect_async(format!("{}/responses", fixture.ws_url())).await?;
        socket.send(Message::Text("{}".into())).await?;
        reached.cancelled().await;
        socket.send(Message::Text("{}".into())).await?;
        let _ = socket.next().await;
        assert!(
            fixture
                .finish()
                .await
                .unwrap_err()
                .to_string()
                .contains("request_before_release")
        );
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn shutdown_releases_an_incomplete_request_body() -> Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let fixture = FixtureServer::start(vec![]).await?;
    let mut stream = tokio::net::TcpStream::connect(fixture.address()).await?;
    stream.write_all(b"POST /v1/responses HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nContent-Length: 100\r\n\r\n").await?;
    let mut status = String::new();
    let mut reader = BufReader::new(stream);
    tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut status)).await??;
    assert!(status.starts_with("HTTP/1.1 100"), "{status}");
    tokio::time::timeout(Duration::from_secs(3), fixture.shutdown()).await??;
    Ok(())
}
