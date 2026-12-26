use std::time::Duration;

use futures::{SinkExt, StreamExt};
use pl_provider_fixture::{FixtureServer, fault::Scenario};
use serde_json::json;
use tokio::time::timeout;
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[tokio::test]
async fn declarative_replay_preserves_sse_and_websocket_payload_bytes() {
    let scenario = Scenario::from_json(
        r#"{
          "steps": [
            {
              "transport": "chat",
              "request": {"match": "exact", "body": {}},
              "reply": {
                "status": 200,
                "headers": [{"name": "content-type", "value": "text/event-stream"}],
                "chunks": [{"hex": "efbbbf"}, {"text": ": comment\r\ndata: 界\r\r"}, {"hex": "ff"}]
              }
            },
            {
              "transport": "responses_websocket",
              "request": {"match": "exact", "body": {"type": "response.create"}},
              "frames": [
                {"kind": "text", "text": " { broken JSON }\r\n"},
                {"kind": "close", "code": 1000, "reason": "test complete"}
              ]
            }
          ]
        }"#
        .as_bytes(),
    )
    .unwrap();
    let fixture = FixtureServer::start(scenario.into_steps()).await.unwrap();
    timeout(Duration::from_secs(5), async {
        let body = reqwest::Client::new()
            .post(format!("{}/chat/completions", fixture.base_url()))
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(
            &body[..],
            b"\xef\xbb\xbf: comment\r\ndata: \xe7\x95\x8c\r\r\xff"
        );

        let (mut socket, _) = connect_async(format!("{}/responses", fixture.ws_url()))
            .await
            .unwrap();
        socket
            .send(Message::Text(r#"{"type":"response.create"}"#.into()))
            .await
            .unwrap();
        assert_eq!(
            socket.next().await.unwrap().unwrap(),
            Message::Text(" { broken JSON }\r\n".into())
        );
        let Message::Close(Some(frame)) = socket.next().await.unwrap().unwrap() else {
            panic!("expected the configured close frame");
        };
        assert_eq!(u16::from(frame.code), 1000);
        assert_eq!(frame.reason.as_str(), "test complete");
    })
    .await
    .expect("loopback replay completes");
    fixture.finish().await.unwrap();
}

#[test]
fn invalid_framing_configurations_fail_before_startup() {
    for (step, diagnostic) in [
        (
            json!({"transport": "websocket_handshake", "status": 200}),
            "handshake rejection requires a 4xx or 5xx HTTP status",
        ),
        (
            json!({
                "transport": "responses_websocket",
                "request": {"match": "exact", "body": {}},
                "frames": [{"kind": "close", "code": 1006, "reason": ""}]
            }),
            "invalid WebSocket server close code 1006",
        ),
        (
            json!({
                "transport": "responses_websocket",
                "request": {"match": "exact", "body": {}},
                "frames": [{"kind": "close", "code": 1000, "reason": "界".repeat(42)}]
            }),
            "WebSocket close reason exceeds 123 bytes",
        ),
        (
            json!({
                "transport": "chat",
                "request": {"match": "exact", "body": {}},
                "reply": {"status": 205, "chunks": [{"text": "unexpected body"}]}
            }),
            "a bodyless HTTP status cannot send or interrupt a response body",
        ),
    ] {
        let scenario = serde_json::to_vec(&json!({"steps": [step]})).unwrap();
        let error = Scenario::from_json(&scenario).unwrap_err();
        assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
    }
}
