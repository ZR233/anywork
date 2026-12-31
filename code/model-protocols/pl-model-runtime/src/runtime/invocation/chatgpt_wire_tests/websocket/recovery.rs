use super::*;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

#[tokio::test]
async fn siwc_ws_plain_generation_replays_close_1000_and_partial_disconnect_once() {
    for partial in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, runtime) = ws_fixture(&listener);
        let session = ModelSession::default();
        let client = async {
            let response = runtime
                .complete(prompt(), scoped(&session, "replay"))
                .await
                .unwrap();
            assert_eq!(response.content.as_deref(), Some("recovered"));
            assert_eq!(response.settlements.len(), 2);
            let receipt: crate::runtime::billing::ModelSubAttemptReceipt =
                serde_json::from_str(response.settlements[0].content()).unwrap();
            if partial {
                assert_eq!(receipt.billing.accounting.usage.total_tokens, Some(14));
            }
            assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
            session.close().await.unwrap();
        };
        let server = async {
            let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
            assert_full(&receive(&mut socket).await);
            if partial {
                partial_generation(&mut socket).await;
                drop(socket);
            } else {
                socket
                    .send(Message::Close(Some(CloseFrame {
                        code: CloseCode::Normal,
                        reason: "fixture".into(),
                    })))
                    .await
                    .unwrap();
            }
            let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
            assert_full(&receive(&mut socket).await);
            for event in pl_provider_fixture::responses_text("recovered", "new", "fixture-model") {
                send(&mut socket, event).await;
            }
        };
        bounded(Box::pin(client), Box::pin(server)).await;
    }
}

#[tokio::test]
async fn siwc_ws_repeated_ambiguous_disconnect_stops_after_one_replay() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let session = ModelSession::default();
    let client = async {
        let failure = runtime
            .complete(prompt(), scoped(&session, "repeat"))
            .await
            .unwrap_err();
        assert_eq!(failure.settlements.len(), 2);
        assert_eq!(failure.accounting.usage.total_tokens, Some(14));
        assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
        session.close().await.unwrap();
    };
    let server = async {
        for _ in 0..2 {
            let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
            assert_full(&receive(&mut socket).await);
            partial_generation(&mut socket).await;
        }
    };
    assert_no_extra_connection(&listener, client, server).await;
}

#[tokio::test]
async fn siwc_ws_first_frame_connection_limit_uses_shared_budget_without_http_fallback() {
    for succeeds in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, runtime) = ws_fixture(&listener);
        let session = ModelSession::default();
        let client = async {
            let result = runtime.complete(prompt(), scoped(&session, "limit")).await;
            if succeeds {
                assert_eq!(result.unwrap().settlements.len(), 3);
            } else {
                assert_eq!(result.unwrap_err().settlements.len(), 6);
            }
            assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
            session.close().await.unwrap();
        };
        let server = async {
            let attempts = if succeeds { 3 } else { 6 };
            for index in 0..attempts {
                let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
                assert_full(&receive(&mut socket).await);
                let frame = if succeeds && index == attempts - 1 {
                    empty_completion("recovered")
                } else {
                    connection_limit()
                };
                send(&mut socket, frame).await;
            }
        };
        assert_no_extra_connection(&listener, client, server).await;
    }
}

#[tokio::test]
async fn siwc_ws_late_or_mixed_connection_limit_is_not_a_rejection_proof() {
    for case in 0..5 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, runtime) = ws_fixture(&listener);
        let session = ModelSession::default();
        let client = async {
            let failure = runtime
                .complete(prompt(), scoped(&session, "late-limit"))
                .await
                .unwrap_err();
            assert_eq!(failure.settlements.len(), 1);
            if case == 3 {
                assert_eq!(
                    failure.source.provider_failure_ref().unwrap().kind,
                    ProviderFailureKind::Authentication
                );
            }
            if case == 4 {
                assert_eq!(
                    failure.source.provider_failure_ref().unwrap().kind,
                    ProviderFailureKind::Quota
                );
            }
            assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
            session.close().await.unwrap();
        };
        let server = async {
            let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
            receive(&mut socket).await;
            let mut frame = connection_limit();
            match case {
                0 => send(&mut socket, json!({"type":"fixture.ignored"})).await,
                1 => partial_generation(&mut socket).await,
                2 => {
                    frame["usage"] = json!({"input_tokens":11,"output_tokens":3,"total_tokens":14})
                }
                3 => frame["status"] = json!(401),
                4 => frame["error"]["type"] = json!("insufficient_quota"),
                _ => unreachable!(),
            }
            send(&mut socket, frame).await;
        };
        assert_no_extra_connection(&listener, client, server).await;
    }
}

#[tokio::test]
async fn siwc_ws_hosted_tools_and_cancellation_forbid_ambiguous_replay() {
    for cancel_call in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, mut runtime) = ws_fixture(&listener);
        let mut request = prompt();
        if !cancel_call {
            runtime.model.spec.capabilities.web_search = true;
            runtime
                .endpoint
                .service_capabilities
                .web_search
                .hosted_responses = true;
            request.tools.push(crate::completion::ToolSpec::WebSearch {
                options: crate::completion::HostedWebSearchOptions::OpenAi {
                    external_web_access: false,
                    indexed_web_access: None,
                    filters: None,
                    user_location: None,
                    search_context_size: None,
                    search_content_types: None,
                },
            });
        }
        let session = ModelSession::default();
        let cancel = CancellationToken::new();
        let client = async {
            let failure = runtime
                .complete(
                    request,
                    scoped(&session, "unsafe").with_cancellation(Some(cancel.clone())),
                )
                .await
                .unwrap_err();
            assert_eq!(failure.settlements.len(), 1);
            assert_eq!(failure.is_cancelled(), cancel_call);
            assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
            session.close().await.unwrap();
        };
        let server = async {
            let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
            receive(&mut socket).await;
            if cancel_call {
                cancel.cancel();
                assert!(!matches!(socket.next().await, Some(Ok(Message::Text(_)))));
            }
        };
        assert_no_extra_connection(&listener, client, server).await;
    }
}

#[tokio::test]
async fn all_accounts_response_timeouts_share_a_single_retry_across_http_phases() {
    for subscription in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, mut runtime) = wire_fixture(subscription, &listener);
        runtime.http_client =
            crate::runtime::client::inference_http_client(Duration::from_millis(250))
                .no_proxy()
                .build()
                .unwrap();
        let session = ModelSession::default();
        let client = async {
            let failed = runtime
                .complete(prompt(), scoped(&session, "http-timeout"))
                .await
                .unwrap_err();
            assert_eq!(failed.settlements.len(), 2);
            assert!(pl_model_wire::provider_error::is_timeout_failure(
                failed.source.provider_failure_ref().unwrap()
            ));
            assert_eq!(failed.accounting.usage.total_tokens, Some(14));
            session.close().await.unwrap();
        };
        let ready = tokio::sync::Notify::new();
        let server = async {
            // No response headers: the first attempt times out in Request.
            let (first, _) = read_handshake(&listener).await;
            let (mut second, _) = read_handshake(&listener).await;
            // The retry receives headers and usage, then times out in Stream.
            let event = format!(
                "data: {}\n\n",
                json!({"type":"response.in_progress","response":{
                    "id":"partial","model":"fixture-model",
                    "usage":{"input_tokens":11,"output_tokens":3,"total_tokens":14}
                }})
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{event}\r\n",
                event.len()
            );
            second
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
            ready.notify_one();
            // Keep both sockets alive. Closing either is not our timeout stimulus.
            let _held = (first, second);
            std::future::pending::<()>().await;
        };
        bounded_timeout_exchange(&listener, &ready, Box::pin(client), Box::pin(server)).await;
    }
}

#[tokio::test]
async fn siwc_http_response_timeout_can_recover_plain_generation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = wire_fixture(true, &listener);
    runtime.http_client = crate::runtime::client::inference_http_client(Duration::from_millis(250))
        .no_proxy()
        .build()
        .unwrap();
    let client = async {
        let response = runtime
            .complete(prompt(), ModelInvocationContext::default())
            .await
            .unwrap();
        assert_eq!(response.content.as_deref(), Some("fixture output"));
        assert_eq!(response.settlements.len(), 2);
    };
    let server = async {
        let (_held, _) = read_handshake(&listener).await;
        super::super::record(&listener, false).await;
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(Box::pin(client), Box::pin(server));
    })
    .await
    .expect("plain subscription HTTP timeout must recover");
}

#[tokio::test]
async fn siwc_ws_timeout_and_disconnect_share_the_ambiguous_replay_allowance() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = ws_fixture(&listener);
    runtime.response_idle_timeout = Duration::from_millis(250);
    let session = ModelSession::default();
    let client = async {
        let failed = runtime
            .complete(prompt(), scoped(&session, "ws-timeout"))
            .await
            .unwrap_err();
        assert_eq!(failed.settlements.len(), 2);
        assert_eq!(failed.accounting.usage.total_tokens, Some(14));
        assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
        session.close().await.unwrap();
    };
    let server = async {
        let (mut first, _, _) = upgrade(&listener, "synthetic-access").await;
        receive(&mut first).await;
        let (mut second, _, _) = upgrade(&listener, "synthetic-access").await;
        assert_full(&receive(&mut second).await);
        partial_generation(&mut second).await;
    };
    tokio::time::timeout(
        Duration::from_secs(20),
        assert_no_extra_connection(&listener, Box::pin(client), Box::pin(server)),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn response_timeout_allowance_survives_context_compaction() {
    for subscription in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, mut runtime) = wire_fixture(subscription, &listener);
        runtime.http_client =
            crate::runtime::client::inference_http_client(Duration::from_millis(250))
                .no_proxy()
                .build()
                .unwrap();
        let session = ModelSession::default();
        let ready = tokio::sync::Notify::new();
        let client = async {
            let context = recovery_context(&session, None);
            let mut report = crate::runtime::invocation::InvocationReport::default();
            let failure = runtime
                .complete_with_report(follow_up(), context, &mut report)
                .await
                .unwrap_err();
            assert_eq!(failure.settlements.len(), 2);
            assert_eq!(
                report.stop,
                Some(crate::runtime::ModelRecoveryStopReason::ContextCompactionRequired)
            );
            let grant = report.recovery.take().unwrap();
            let copied = grant.clone();
            let failure = runtime
                .complete_with_report(
                    prompt(),
                    recovery_context(&session, Some(grant)),
                    &mut report,
                )
                .await
                .unwrap_err();
            assert_eq!(
                failure.settlements.len(),
                1,
                "compaction must not mint another timeout retry"
            );
            assert!(copied.is_consumed());
            assert_eq!(report.retry, Some(2));
            assert_eq!(
                report.stop,
                Some(crate::runtime::ModelRecoveryStopReason::BudgetExhausted)
            );
            session.close().await.unwrap();
        };
        let server = async {
            let (_first, _) = read_handshake(&listener).await;
            super::super::reply(
                &listener,
                "200 OK",
                Some("text/event-stream"),
                &format!("data: {}\n\n", context_limit()),
            )
            .await;
            let (_third, _) = read_handshake(&listener).await;
            ready.notify_one();
            std::future::pending::<()>().await;
        };
        bounded_timeout_exchange(&listener, &ready, Box::pin(client), Box::pin(server)).await;
    }
}

#[tokio::test]
async fn response_timeout_does_not_add_to_five_shared_retries() {
    for subscription in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, mut runtime) = wire_fixture(subscription, &listener);
        runtime.http_client =
            crate::runtime::client::inference_http_client(Duration::from_millis(250))
                .no_proxy()
                .build()
                .unwrap();
        let ready = tokio::sync::Notify::new();
        let client = async {
            let mut report = crate::runtime::invocation::InvocationReport::default();
            let failure = runtime
                .complete_with_report(prompt(), ModelInvocationContext::default(), &mut report)
                .await
                .unwrap_err();
            assert_eq!(failure.settlements.len(), 6);
            assert_eq!(report.retry, Some(5));
            assert_eq!(
                report.stop,
                Some(crate::runtime::ModelRecoveryStopReason::BudgetExhausted)
            );
            assert!(pl_model_wire::provider_error::is_timeout_failure(
                failure.source.provider_failure_ref().unwrap()
            ));
        };
        let server = async {
            for _ in 0..5 {
                super::super::reply(
                    &listener,
                    "429 Too Many Requests",
                    Some("application/json"),
                    r#"{"error":{"code":"rate_limit_exceeded","message":"wait","retry_after_ms":1}}"#,
                )
                .await;
            }
            let (_last, _) = read_handshake(&listener).await;
            ready.notify_one();
            std::future::pending::<()>().await;
        };
        bounded_timeout_exchange(&listener, &ready, Box::pin(client), Box::pin(server)).await;
    }
}

#[tokio::test]
async fn siwc_native_compaction_timeout_never_replays_an_unknown_checkpoint() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = wire_fixture(true, &listener);
    runtime.http_client = crate::runtime::client::inference_http_client(Duration::from_millis(250))
        .no_proxy()
        .build()
        .unwrap();
    let ready = tokio::sync::Notify::new();
    let client = async {
        let failure = runtime
            .compaction()
            .unwrap()
            .checkpoint(prompt(), ModelInvocationContext::default())
            .await
            .unwrap_err();
        assert_eq!(failure.settlements.len(), 1);
        assert!(pl_model_wire::provider_error::is_timeout_failure(
            failure.source.provider_failure_ref().unwrap()
        ));
    };
    let server = async {
        let (_held, _) = read_handshake(&listener).await;
        ready.notify_one();
        std::future::pending::<()>().await;
    };
    bounded_timeout_exchange(&listener, &ready, Box::pin(client), Box::pin(server)).await;
}

#[tokio::test]
async fn siwc_uncertain_replay_allowance_survives_context_compaction() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let session = ModelSession::default();
    let client = async {
        let mut report = crate::runtime::invocation::InvocationReport::default();
        let failure = runtime
            .complete_with_report(follow_up(), recovery_context(&session, None), &mut report)
            .await
            .unwrap_err();
        assert_eq!(failure.settlements.len(), 2);
        let grant = report.recovery.take().unwrap();
        let failure = runtime
            .complete_with_report(
                prompt(),
                recovery_context(&session, Some(grant)),
                &mut report,
            )
            .await
            .unwrap_err();
        assert_eq!(failure.settlements.len(), 1);
        assert_eq!(report.retry, Some(2));
        assert_eq!(
            report.stop,
            Some(crate::runtime::ModelRecoveryStopReason::BudgetExhausted)
        );
        assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
        session.close().await.unwrap();
    };
    let server = async {
        for index in 0..3 {
            let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
            assert_full(&receive(&mut socket).await);
            if index == 1 {
                send(&mut socket, context_limit()).await;
            }
        }
    };
    assert_no_extra_connection(&listener, Box::pin(client), Box::pin(server)).await;
}

async fn partial_generation(socket: &mut WebSocketStream<TcpStream>) {
    send(
        socket,
        json!({"type":"response.in_progress","response":{
            "id":"partial","model":"fixture-model",
            "usage":{"input_tokens":11,"output_tokens":3,"total_tokens":14}
        }}),
    )
    .await;
    send(
        socket,
        json!({"type":"response.output_text.delta","item_id":"item-partial",
            "output_index":0,"content_index":0,"delta":"discard this partial"}),
    )
    .await;
}

async fn assert_no_extra_connection(
    listener: &TcpListener,
    client: impl Future<Output = ()>,
    server: impl Future<Output = ()>,
) {
    let done = tokio::sync::Notify::new();
    let client = async {
        client.await;
        done.notify_one();
    };
    let server = async {
        server.await;
        tokio::select! {
            biased;
            () = done.notified() => {}
            _ = listener.accept() => panic!("unexpected inference replay or HTTP fallback"),
        }
    };
    bounded(Box::pin(client), Box::pin(server)).await;
}

fn connection_limit() -> Value {
    json!({"type":"error","error":{
        "code":"websocket_connection_limit_reached","message":"connection lifetime reached",
        "retry_after_ms":1
    }})
}

async fn bounded_timeout_exchange(
    listener: &TcpListener,
    ready: &tokio::sync::Notify,
    client: impl Future<Output = ()>,
    server: impl Future<Output = ()>,
) {
    // The server deliberately holds the last response open. Finish with the
    // client, not join!, and fail immediately if it sends a third request.
    let done = tokio::sync::Notify::new();
    let client = async {
        client.await;
        done.notify_one();
    };
    let server = async {
        let serve = async {
            // Polling the scripted server runs it until it waits forever.
            server.await;
        };
        tokio::pin!(serve);
        tokio::select! {
            () = &mut serve => panic!("timeout server must retain its sockets"),
            () = done.notified() => return,
            () = ready.notified() => {}
        }
        tokio::select! {
            biased;
            () = done.notified() => {}
            _ = listener.accept() => panic!("more than one response-timeout retry"),
            () = &mut serve => panic!("timeout server must retain its sockets"),
        }
    };
    tokio::time::timeout(Duration::from_secs(25), async {
        tokio::join!(Box::pin(client), Box::pin(server));
    })
    .await
    .expect("response timeout recovery did not terminate");
}

fn recovery_context(
    session: &ModelSession,
    grant: Option<pl_model_types::model::ModelContextRecovery>,
) -> ModelInvocationContext {
    scoped(session, "recovery-thread")
        .with_trace_metadata(crate::completion::CompletionTraceContext {
            session_id: "recovery-thread".into(),
            turn_id: "recovery-turn".into(),
            inference_id: "recovery-inference".into(),
        })
        .with_stream(Some(
            pl_model_types::model::ModelStreamSender::detached(128 * 1024).with_member_observer(
                super::super::AcceptMembers,
                grant,
                None,
            ),
        ))
}

fn context_limit() -> Value {
    json!({"type":"error","error":{"code":"context_length_exceeded","message":"too large"}})
}
