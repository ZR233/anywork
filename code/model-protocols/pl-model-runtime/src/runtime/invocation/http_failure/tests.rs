use super::storage::private_tempdir;
use crate::completion::{CompletionRequest, Message, MessageContent, MessageRole};
use crate::model::{CatalogModel, ModelTransportProfile};
use crate::runtime::{ModelInvocationContext, ModelRuntime, ModelSession};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
use serde_json::{Value, json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[test]
fn captures_omit_escaped_fragmented_and_interrupted_credentials_but_keep_safe_wire_text() {
    use super::{encode, storage};
    use pl_model_wire::transport::SseAttempt;
    use reqwest::{Method, Request};
    use std::fs;

    fn deltas(chunks: impl IntoIterator<Item = impl ToString>) -> String {
        chunks
            .into_iter()
            .map(|part| {
                let data = json!({"type":"response.output_text.delta", "delta":part.to_string()});
                format!("data: {data}\n\n")
            })
            .collect()
    }

    let private = "fixture-private-value";
    let single_chars = deltas(private.chars());
    let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789".repeat(64);
    let ordinary_stream = deltas(alphabet.chars());
    let escaped = json!({"arguments": r#"{"message":"fixture\/private"}"#}).to_string();
    let nested = json!({"arguments": r#"{"message":"fixture\u002fprivate"}"#}).to_string();
    let (prefix, suffix) = nested.split_at(nested.find("002f").unwrap());
    let fragmented = deltas([prefix, suffix]);
    let cut = deltas([prefix]);
    let deep = (0..6).fold("text".to_owned(), |value, _| {
        json!({"arguments":value}).to_string()
    });
    let interrupted = format!("data: {{\"message\":\"fixture-private{}", " ".repeat(100));
    let safe = r#"{"message":"中文：Basic English, C:\\Users\\aiza\\file.txt https://example.invalid/a%20b","arguments":"{\"path\":\"C:\\\\Users\\\\name\",\"count\":2}"}"#;
    for (raw, complete, status) in [
        (r#"{"message":"fixture\tprivate"}"#, true, "omittedUnsafe"),
        (
            "data: {\"delta\":\"fixture-\"}\n\ndata: {\"delta\":\"private-value\"}\n\n",
            true,
            "omittedUnsafe",
        ),
        (single_chars.as_str(), true, "omittedUnsafe"),
        (interrupted.as_str(), false, "omittedUnsafe"),
        (escaped.as_str(), true, "omittedUnsafe"),
        (fragmented.as_str(), true, "omittedUnsafe"),
        (cut.as_str(), false, "omittedUnsafe"),
        (deep.as_str(), true, "omittedUnsafe"),
        (ordinary_stream.as_str(), true, "complete"),
        (safe, true, "complete"),
        ("public", true, "truncated"),
    ] {
        let temp = private_tempdir();
        let root = temp.path().canonicalize().unwrap();
        let mut request = Request::new(Method::POST, "https://example.invalid".parse().unwrap());
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {private}").parse().unwrap(),
        );
        request
            .headers_mut()
            .insert("x-api-key", "fixture\tprivate".parse().unwrap());
        request
            .headers_mut()
            .append("x-api-key", "fixture/private".parse().unwrap());
        request.headers_mut().insert(
            "x-auth-token",
            "dAb7Qx2Nm9Yp4Rs6Tu8Vw0Zk3Lh5Jc1EfG".parse().unwrap(),
        );
        *request.body_mut() = Some(raw.to_owned().into());
        let attempt = SseAttempt::new(
            &request,
            if status == "truncated" {
                5
            } else {
                2 * raw.len()
            },
        );
        let (mut facts, bodies) = attempt.finish();
        let mut bodies = bodies.unwrap();
        facts.eof = complete;
        facts.received_bytes = raw.len() as u64;
        let remaining = if status == "truncated" { 0 } else { raw.len() };
        bodies
            .response
            .extend_from_slice(&raw.as_bytes()[..remaining]);
        let record = encode(json!({}), facts, bodies, &attempt.diagnostics);
        storage::save(&root, &record).unwrap();
        let path = fs::read_dir(root.join("http-failures"))
            .unwrap()
            .map(|item| item.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "json"))
            .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["response"]["status"], status);
        match status {
            "complete" => {
                assert_eq!(saved["request"]["body"], raw);
                assert_eq!(saved["response"]["body"], raw);
            }
            "truncated" => {
                assert_eq!(
                    saved["request"],
                    json!({"status":"truncated","body":"publi"})
                );
                assert_eq!(saved["response"]["body"], "");
            }
            _ => {
                assert!(saved["request"].get("body").is_none());
                assert!(saved["response"].get("body").is_none());
            }
        }
    }
}

#[tokio::test]
async fn capture_keeps_each_failure_before_recovery_but_not_success_or_cancellation() {
    // Give only this process the capture directory. Waiting for process exit also
    // drains spawn_blocking writes without polling files or sleeping.
    const CHILD: &str = "ANYWORK_TEST_HTTP_CAPTURE_CHILD";
    const NAME: &str = "runtime::invocation::http_failure::tests::capture_keeps_each_failure_before_recovery_but_not_success_or_cancellation";
    if std::env::var_os(CHILD).is_some() {
        run_requests().await;
        return;
    }
    let temp = private_tempdir();
    let root = temp.path().canonicalize().unwrap();
    let blocker = root.join("not-a-directory");
    std::fs::write(&blocker, b"user").unwrap();
    // Both the retry and cancellation paths must be independent of write failures.
    for destination in [&blocker, &root] {
        let output = tokio::time::timeout(
            Duration::from_secs(20),
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME])
                .env(CHILD, "1")
                .env("ANYWORK_HTTP_FAILURE_DIR", destination)
                .env_remove("ANYWORK_WIRE_CAPTURE_DIR")
                .env("NO_PROXY", "*")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(std::fs::read(&blocker).unwrap(), b"user");
    let mut records = Vec::new();
    for entry in std::fs::read_dir(temp.path().join("http-failures")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let text = std::fs::read_to_string(path).unwrap();
        assert!(!text.contains("fixture-private-value"));
        assert!(!text.contains("success-only"));
        let record: Value = serde_json::from_str(&text).unwrap();
        let sent = record["request"]["body"].as_str().unwrap();
        assert!(sent.contains("capture probe"));
        assert_eq!(record["http"]["requestBytes"], sent.len());
        assert_eq!(record["request"]["status"], "complete");
        assert_eq!(record["response"]["status"], "complete");
        records.push(record);
    }
    records.sort_by_key(|record| record["generation"].as_u64());
    assert_eq!(records.len(), 2);
    let first = &records[0];
    assert_eq!(first["http"]["status"], 503);
    assert_eq!(first["http"]["firstContentMs"], Value::Null);
    assert!(first["http"]["firstByteMs"].is_number());
    let body = first["response"]["body"].as_str().unwrap();
    assert!(body.len() > 16_384 && body.ends_with("tail\"}"));
    assert_eq!(first["http"]["receivedBytes"], body.len());
    let second = &records[1];
    assert_eq!(second["retry"], 1);
    assert_eq!(second["logicalRequestId"], first["logicalRequestId"]);
    assert_eq!(second["http"]["status"], 200);
    assert_eq!(second["http"]["eof"], true);
    assert!(second["http"]["firstContentMs"].is_number());
    assert!(second["http"]["lastEventMs"].is_number());
    assert!(
        second["response"]["body"]
            .as_str()
            .unwrap()
            .contains("data:")
    );
}

async fn run_requests() {
    let mut partial = responses_text("unfinished", "partial", "probe-model");
    partial.pop();
    let reached = CancellationToken::new();
    let release = CancellationToken::new();
    let replies = [
        Reply::JsonStatus {
            status: 503,
            body: json!({"padding": format!("fixture-private-value{}tail", "x".repeat(20_000))}),
        },
        Reply::Sse(partial),
        Reply::Sse(responses_text("success-only", "success", "probe-model")),
        Reply::GatedSse {
            before: Vec::new(),
            reached: reached.clone(),
            release: release.clone(),
            after: Vec::new(),
        },
    ];
    let steps = replies
        .into_iter()
        .enumerate()
        .map(|(n, reply)| Step::prompt(Protocol::ResponsesHttp, "capture probe", n, reply))
        .collect();
    let fixture = FixtureServer::start(steps).await.unwrap();
    let mut model = CatalogModel::compatible("probe-model");
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let mut endpoint =
        pl_model_openai::endpoint::compatible_endpoint("fixture", fixture.base_url());
    endpoint.http_headers =
        Some([("x-api-key".to_owned(), "fixture-private-value".to_owned())].into());
    let runtime = ModelRuntime::bind_with_files(
        "fixture",
        endpoint,
        model,
        &pl_model_openai_wire::OPENAI_WIRE_CODEC,
        pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
        &pl_model_openai_wire::files::OpenAiFiles::new(),
    )
    .unwrap();
    let request = CompletionRequest::builder()
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text("capture probe"),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build();
    let session = ModelSession::default();
    let response = runtime
        .complete(
            request.clone(),
            ModelInvocationContext::new(session.clone()),
        )
        .await
        .unwrap();
    assert_eq!(response.content.as_deref(), Some("success-only"));
    let first: crate::runtime::ModelSubAttemptReceipt =
        serde_json::from_str(response.settlements[0].content()).unwrap();
    let details = first.provider_failure.unwrap().details.unwrap();
    assert_eq!(details["httpAttempt"]["http"]["status"], 503);
    assert!(!details.to_string().contains("capture probe"));
    assert!(!details.to_string().contains("fixture-private-value"));
    let cancellation = CancellationToken::new();
    let cancelled = runtime.complete(
        request,
        ModelInvocationContext::new(session.clone()).with_cancellation(Some(cancellation.clone())),
    );
    let (result, ()) = tokio::join!(cancelled, async {
        reached.cancelled().await;
        cancellation.cancel();
    });
    assert!(result.unwrap_err().is_cancelled());
    release.cancel();
    session.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 4);
}
