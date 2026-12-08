//! Fault the actual SDK transport before any prompt bytes can reach the peer.
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream};

use super::*;

struct RejectWrites {
    writer: DuplexStream,
    reject: Arc<AtomicBool>,
    rejected: Arc<AtomicU64>,
}

impl AsyncWrite for RejectWrites {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if self.reject.load(Ordering::Acquire) {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            return Poll::Ready(Err(std::io::Error::other("fixture rejected before write")));
        }
        Pin::new(&mut self.writer).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.writer).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.writer).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn unwritten_sdk_prompt_cannot_replace_confirmed_sidebar_or_create_initial_state() {
    for prior in [false, true] {
        tokio::time::timeout(Duration::from_secs(10), async {
            let resources = tests::test_resources();
            let (writer, reader) = tokio::io::duplex(64 * 1024);
            let (mut responses, incoming) = tokio::io::duplex(64 * 1024);
            let peer = tokio::spawn(async move {
                let mut lines = BufReader::new(reader).lines();
                let mut prompts = Vec::new();
                while let Some(line) = lines.next_line().await.unwrap() {
                    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let result = match request["method"].as_str().unwrap() {
                        "initialize" => serde_json::json!({
                            "protocolVersion": 1,
                            "agentCapabilities": {"sessionCapabilities": {"close": {}}}
                        }),
                        "session/new" => serde_json::json!({"sessionId": "business"}),
                        "session/prompt" => {
                            prompts.push(request["params"]["prompt"].clone());
                            serde_json::json!({"stopReason": "end_turn"})
                        }
                        "session/close" => serde_json::json!({}),
                        method => panic!("unexpected SDK request: {method}"),
                    };
                    let mut reply = serde_json::to_vec(&serde_json::json!({
                        "jsonrpc": "2.0", "id": request["id"], "result": result
                    }))
                    .unwrap();
                    reply.push(b'\n');
                    responses.write_all(&reply).await.unwrap();
                }
                prompts
            });
            let reject = Arc::new(AtomicBool::new(false));
            let rejected = Arc::new(AtomicU64::new(0));
            let (connection, wire) = pl_acp::connection::channel(
                None,
                pl_acp::auth::CleanupBudget::new(Duration::from_secs(2)),
            );
            let wire = tokio::spawn(wire.run(
                RejectWrites {
                    writer,
                    reject: reject.clone(),
                    rejected: rejected.clone(),
                },
                incoming,
            ));
            let prepare_resources = resources.clone();
            let (session, mut observer, driver) = pl_acp::session::channel(OpenRequest {
                cwd: "/fixture".into(),
                intent: pl_acp::session::Open::New,
                cleanup: pl_acp::auth::CleanupBudget::new(Duration::from_secs(2)),
                expected_server_version: None,
                prepare: Some(Arc::new(move |_| {
                    let resources = prepare_resources.clone();
                    Box::pin(async move {
                        Ok(OpenSetup {
                            on_host_context: Some(resources.host_context_observer()),
                            ..OpenSetup::default()
                        })
                    })
                })),
                on_text_performance: None,
                on_statistics_observation: None,
            });
            let driver = tokio::spawn(driver.run(connection.clone()));
            while !matches!(
                observer.recv().await.unwrap(),
                pl_acp::session::Event::Ready(_)
            ) {}
            let host_state = |text: &str| {
                Some(AcpLatestTurnHostState {
                    content: text.into(),
                    workflow_revision: None,
                    run_sequence: None,
                })
            };
            if prior {
                let run = session
                    .submit_with_admission(
                        vec!["first".into()],
                        vec!["confirmed".into()],
                        None,
                        None,
                        resources.retain_host_state_on_admission(host_state("confirmed")),
                    )
                    .await
                    .unwrap();
                loop {
                    if let pl_acp::session::Event::Completed(completed) =
                        observer.recv().await.unwrap()
                    {
                        assert_eq!(completed.run, run);
                        assert!(completed.result.is_ok());
                        break;
                    }
                }
            }
            let before = resources.latest_turn_host_state(u64::MAX);
            assert_eq!(
                before.as_ref().map(|state| state.content.as_str()),
                prior.then_some("confirmed")
            );
            reject.store(true, Ordering::Release);
            session
                .submit_with_admission(
                    vec!["never reaches peer".into()],
                    vec!["unwritten replacement".into()],
                    None,
                    None,
                    resources.retain_host_state_on_admission(host_state("unwritten replacement")),
                )
                .await
                .unwrap();
            let _exit = driver.await.unwrap();
            connection.cancel();
            let _exit = wire.await.unwrap();
            let prompts = peer.await.unwrap();
            assert!(
                rejected.load(Ordering::Acquire) > 0,
                "actual SDK writes must hit the fault"
            );
            assert_eq!(
                prompts.len(),
                usize::from(prior),
                "peer received zero replacement requests"
            );
            assert_eq!(
                resources.latest_turn_host_state(u64::MAX),
                before,
                "unwritten context must preserve both the previous body and its run (or null)"
            );
        })
        .await
        .expect("real SDK transport and its owned tasks settle");
    }
}
