mod recovery;

use super::{
    Duration, EndpointAuthorization, ModelInvocationContext, ModelRuntime, TcpListener, prompt,
    wire_fixture,
};
use crate::completion::CompletionRequest;
use crate::runtime::{CacheScopeId, ModelSession, PromptCacheScope, RunBudget};
use codex_socket::WebSocketStream;
use codex_socket::tungstenite::Message;
use codex_socket::tungstenite::handshake::server::{Request, Response};
use futures::{SinkExt, StreamExt};
use pl_model_wire::protocol::chatgpt::{
    ChatGptAvailability, ChatGptSubscription, transport_profile,
};
use pl_protocol::credential::{BearerCredential, TokenFuture};
use pl_protocol::{ProviderFailureKind, ProviderFailureStage, ProviderRecovery};
use serde_json::{Value, json};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn siwc_ws_reuses_exact_prefix_and_recovers_only_an_explicit_expired_id() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let session = ModelSession::default();
    let context = scoped(&session, "same-scope");
    let client = async {
        runtime.complete(prompt(), context.clone()).await.unwrap();
        runtime
            .complete(follow_up(), context.clone())
            .await
            .unwrap();
        let mut third = follow_up();
        third.input.push(third.input[0].clone());
        let response = runtime.complete(third, context).await.unwrap();
        assert_eq!(response.content.as_deref(), Some("full input recovered"));
        assert_eq!(response.settlements.len(), 2);
        let counters = session.orchestration_snapshot();
        assert_eq!(counters.continuation_attempts, 2);
        assert_eq!(counters.continuation_invalid, 1);
        assert_eq!(counters.continuation_used, 1);
        assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
        session.close().await.unwrap();
    };
    let server = async {
        let (mut socket, session_id, trace_id) = upgrade(&listener, "synthetic-access").await;
        let full = receive(&mut socket).await;
        assert_full(&full);
        send(&mut socket, empty_completion("previous")).await;
        let incremental = receive(&mut socket).await;
        assert_eq!(incremental["previous_response_id"], "previous");
        assert_eq!(input_len(&incremental), 1);
        send(&mut socket, empty_completion("second")).await;
        let incremental = receive(&mut socket).await;
        assert_eq!(incremental["previous_response_id"], "second");
        assert_eq!(input_len(&incremental), 1);
        send(&mut socket, expired_id()).await;

        let (mut socket, retry_session_id, retry_trace_id) =
            upgrade(&listener, "synthetic-access").await;
        assert_eq!(session_id, retry_session_id);
        assert_ne!(trace_id, retry_trace_id);
        let retry = receive(&mut socket).await;
        assert_full(&retry);
        assert_eq!(input_len(&retry), input_len(&full) + 2);
        for event in
            pl_provider_fixture::responses_text("full input recovered", "retry", "fixture-model")
        {
            send(&mut socket, event).await;
        }
    };
    bounded(client, server).await;
}

#[tokio::test]
async fn siwc_ws_renews_between_requests_without_interrupting_the_active_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let session = ModelSession::default();
    let context = scoped(&session, "same-scope");
    let (mut old, count, affinity, trace) = prime_connection(&listener, &runtime, &context).await;
    advance_connection_age(60 * 60 - 2).await;
    let client = async {
        let mut request = follow_up();
        for _ in 0..3 {
            let response = runtime
                .complete(request.clone(), context.clone())
                .await
                .unwrap();
            assert_eq!(response.settlements.len(), 1);
            request.input.push(request.input[0].clone());
        }
        let stats = session.orchestration_snapshot();
        assert_eq!(stats.continuation_attempts, 2);
        assert_eq!(stats.continuation_used, 2);
        assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
        session.close().await.unwrap();
    };
    let server = async {
        assert_eq!(receive(&mut old).await["previous_response_id"], "first");
        // Cross the renewal threshold while a response is still pending.
        advance_connection_age(2).await;
        send(&mut old, empty_completion("second")).await;
        assert!(matches!(
            old.next().await,
            None | Some(Err(_) | Ok(Message::Close(_)))
        ));
        let (mut new, next_affinity, next_trace) = upgrade(&listener, "synthetic-access").await;
        assert_eq!(affinity, next_affinity);
        assert_ne!(trace, next_trace);
        let full = receive(&mut new).await;
        assert_full(&full);
        assert_eq!(input_len(&full), count + 2);
        send(&mut new, empty_completion("third")).await;
        let incremental = receive(&mut new).await;
        assert_eq!(incremental["previous_response_id"], "third");
        assert_eq!(input_len(&incremental), 1);
        send(&mut new, empty_completion("fourth")).await;
    };
    bounded(client, server).await;
}

#[tokio::test]
async fn siwc_ws_idle_hour_close_starts_a_fresh_connection_without_replaying() {
    use codex_socket::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let session = ModelSession::default();
    let context = scoped(&session, "same-scope");
    let (mut old, count, _, _) = prime_connection(&listener, &runtime, &context).await;
    advance_connection_age(60 * 60).await;
    old.close(Some(CloseFrame {
        code: CloseCode::Normal,
        reason: "expired".into(),
    }))
    .await
    .unwrap();

    let client = async {
        let second = runtime.complete(follow_up(), context).await.unwrap();
        assert_eq!(second.settlements.len(), 1);
        assert_eq!(session.orchestration_snapshot().continuation_attempts, 0);
        assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
        session.close().await.unwrap();
    };
    let server = async {
        let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
        let request = receive(&mut socket).await;
        assert_full(&request);
        assert_eq!(input_len(&request), count + 1);
        send(&mut socket, empty_completion("new")).await;
    };
    bounded(client, server).await;
}

#[tokio::test]
async fn siwc_ws_reset_during_incremental_request_replays_full_input_once() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let session = ModelSession::default();
    let context = scoped(&session, "same-scope");
    let (mut old, count, _, _) = prime_connection(&listener, &runtime, &context).await;
    let client = async {
        let response = runtime.complete(follow_up(), context).await.unwrap();
        assert_eq!(response.content.as_deref(), Some("recovered"));
        let receipts: Vec<_> = response
            .settlements
            .iter()
            .map(|entry| crate::runtime::model_saved_sub_attempt_receipt(entry).unwrap())
            .collect();
        assert_eq!(receipts.len(), 2);
        assert_eq!(
            receipts[0].logical_request_id,
            receipts[1].logical_request_id
        );
        assert_eq!(receipts[0].attempt_id, receipts[1].attempt_id);
        assert_eq!((receipts[0].generation, receipts[1].generation), (0, 1));
        assert_ne!(
            receipts[0].billing.inference_id,
            receipts[1].billing.inference_id
        );
        let failure = receipts[0].provider_failure.as_ref().unwrap();
        assert_eq!(failure.kind, ProviderFailureKind::Transport);
        assert_eq!(failure.context.stage, ProviderFailureStage::Stream);
        assert_eq!(failure.message, "Responses WebSocket connection failed");
        assert!(receipts[1].provider_failure.is_none());
        assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
        session.close().await.unwrap();
    };
    let server = async {
        let delta = receive(&mut old).await;
        assert_eq!(delta["previous_response_id"], "first");
        // A transport reset, not a WebSocket close frame or an explicit rejection.
        drop(old);
        let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
        let request = receive(&mut socket).await;
        assert_full(&request);
        assert_eq!(input_len(&request), count + 1);
        assert_eq!(request["input"][count], delta["input"][0]);
        for event in pl_provider_fixture::responses_text("recovered", "fresh", "fixture-model") {
            send(&mut socket, event).await;
        }
    };
    bounded(client, server).await;
}

async fn prime_connection(
    listener: &TcpListener,
    runtime: &ModelRuntime,
    context: &ModelInvocationContext,
) -> (WebSocketStream<TcpStream>, usize, String, uuid::Uuid) {
    let first = async {
        let (mut socket, affinity, trace) = upgrade(listener, "synthetic-access").await;
        let request = receive(&mut socket).await;
        assert_full(&request);
        send(&mut socket, empty_completion("first")).await;
        (socket, input_len(&request), affinity, trace)
    };
    let (response, connection) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(runtime.complete(prompt(), context.clone()), first)
    })
    .await
    .unwrap();
    assert_eq!(response.unwrap().settlements.len(), 1);
    connection
}

async fn advance_connection_age(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn siwc_ws_continues_after_bound_reasoning_with_output_status() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let session = ModelSession::default();
    let client = async {
        let context = scoped(&session, "same-scope");
        let mut request = prompt();
        let first = runtime
            .complete(request.clone(), context.clone())
            .await
            .unwrap();
        let mut detached = request.clone();
        detached.append_response(&first).unwrap();
        detached.input.push(request.input[0].clone());
        let failure = runtime
            .complete(detached, context.clone())
            .await
            .unwrap_err();
        assert!(
            failure
                .source
                .to_string()
                .contains("unknown credential provenance")
        );
        assert!(failure.settlements.is_empty());

        let isolation =
            crate::runtime::binding_cache_namespace(runtime.account_id(), runtime.endpoint());
        request
            .append_response_from(&first, Some(&isolation))
            .unwrap();
        request.input.push(request.input[0].clone());
        let response = runtime
            .complete(request.clone(), context.clone())
            .await
            .unwrap();
        assert_eq!(response.orchestration.continuation_used, 1);
        // Even a change to a retained native field breaks the exact prefix.
        request.replay_spans[0].output[1]["status"] = json!("incomplete");
        request.input.push(request.input[0].clone());
        let response = runtime.complete(request, context).await.unwrap();
        assert_eq!(response.orchestration.continuation_used, 0);
        session.close().await.unwrap();
    };
    let server = async {
        let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
        assert_full(&receive(&mut socket).await);
        let mut terminal = empty_completion("previous");
        terminal["response"]["output"] = json!([{
            "type":"reasoning", "id":"rs-1", "status":"completed", "encrypted_content":"opaque", "summary":[]
        }, {
            "type":"message", "id":"msg-1", "role":"assistant", "status":"completed",
            "content":[{"type":"output_text","text":"ok","annotations":[]}]
        }]);
        send(&mut socket, terminal).await;
        let next = receive(&mut socket).await;
        assert_eq!(next["previous_response_id"], "previous");
        assert_eq!(input_len(&next), 1);
        send(&mut socket, empty_completion("next")).await;
        let rewritten = receive(&mut socket).await;
        assert_full(&rewritten);
        assert!(
            rewritten["input"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["type"] == "message" && item["status"] == "incomplete")
        );
        send(&mut socket, empty_completion("rewritten")).await;
    };
    bounded(client, server).await;
}

#[tokio::test]
async fn official_ws_does_not_send_an_empty_continuation_for_equal_input() {
    for subscription in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, runtime) = ws_fixture_for(&listener, subscription);
        let session = ModelSession::default();
        let client = async {
            for _ in 0..2 {
                runtime
                    .complete(prompt(), scoped(&session, "unchanged"))
                    .await
                    .unwrap();
            }
            assert_eq!(session.orchestration_snapshot().continuation_attempts, 0);
            session.close().await.unwrap();
        };
        let server = async {
            let mut socket = upgrade_official(&listener, subscription).await;
            for id in ["first", "second"] {
                assert_full(&receive(&mut socket).await);
                send(&mut socket, empty_completion(id)).await;
            }
        };
        bounded(client, server).await;
    }
}

#[tokio::test]
async fn siwc_ws_scope_token_and_cancellation_clear_the_previous_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = ws_fixture(&listener);
    let token = Arc::new(Mutex::new("first-test-token".to_owned()));
    runtime.endpoint.authorization = Some(EndpointAuthorization::new(RotatingCredential(
        token.clone(),
    )));
    let session = ModelSession::default();
    let cancel = CancellationToken::new();
    let client = async {
        runtime
            .complete(prompt(), scoped(&session, "first"))
            .await
            .unwrap();
        *token.lock().unwrap() = "second-test-token".into();
        runtime
            .complete(follow_up(), scoped(&session, "first"))
            .await
            .unwrap();
        let failure = runtime
            .complete(
                follow_up(),
                scoped(&session, "second").with_cancellation(Some(cancel.clone())),
            )
            .await
            .unwrap_err();
        assert!(failure.is_cancelled());
        runtime
            .complete(follow_up(), scoped(&session, "second"))
            .await
            .unwrap();
        assert_eq!(session.orchestration_snapshot().continuation_attempts, 0);
        session.close().await.unwrap();
    };
    let server = async {
        let (mut socket, first_scope, _) = upgrade(&listener, "first-test-token").await;
        assert_full(&receive(&mut socket).await);
        send(&mut socket, empty_completion("first")).await;

        let (mut socket, same_scope, _) = upgrade(&listener, "second-test-token").await;
        assert_eq!(first_scope, same_scope);
        assert_full(&receive(&mut socket).await);
        send(&mut socket, empty_completion("second")).await;

        let (mut socket, new_scope, _) = upgrade(&listener, "second-test-token").await;
        assert_ne!(first_scope, new_scope);
        assert_full(&receive(&mut socket).await);
        cancel.cancel();
        assert!(!matches!(socket.next().await, Some(Ok(Message::Text(_)))));

        let (mut socket, after_cancel_scope, _) = upgrade(&listener, "second-test-token").await;
        assert_eq!(new_scope, after_cancel_scope);
        assert_full(&receive(&mut socket).await);
        send(&mut socket, empty_completion("after-cancel")).await;
    };
    bounded(client, server).await;
}

#[tokio::test]
async fn siwc_ws_never_reuses_the_socket_with_a_replaced_registration() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let mut replacement = runtime.clone();
    let availability = ChatGptAvailability::default();
    availability
        .publish_catalog(
            "new-registration".into(),
            "wire-generation".into(),
            [("fixture-model".into(), true)].into(),
        )
        .unwrap();
    replacement
        .endpoint
        .service_capabilities
        .chatgpt_subscription = Some(ChatGptSubscription::new(
        "new-registration".into(),
        "wire-generation".into(),
        availability,
        true,
    ));
    // Keep the route fingerprint, actual bearer, and prompt cache scope unchanged.
    assert_eq!(
        runtime.connection_fingerprint(),
        replacement.connection_fingerprint()
    );
    let session = ModelSession::default();
    let client = async {
        let context = scoped(&session, "same-scope");
        runtime.complete(prompt(), context.clone()).await.unwrap();
        replacement.complete(follow_up(), context).await.unwrap();
        assert_eq!(session.orchestration_snapshot().continuation_attempts, 0);
        session.close().await.unwrap();
    };
    let server = async {
        let (mut old, old_scope, _) = upgrade(&listener, "synthetic-access").await;
        assert_full(&receive(&mut old).await);
        send(&mut old, empty_completion("previous")).await;
        let (mut new, new_scope, _) = upgrade(&listener, "synthetic-access").await;
        assert_eq!(old_scope, new_scope);
        assert_full(&receive(&mut new).await);
        send(&mut new, empty_completion("new")).await;
    };
    bounded(client, server).await;
}

#[tokio::test]
async fn siwc_ws_plain_disconnect_replays_but_ambiguous_business_rejection_does_not() {
    let mut billed = expired_id();
    billed["usage"] = json!({"input_tokens":11,"output_tokens":3,"total_tokens":14});
    let mut generated = expired_id();
    generated["response"] = json!({
        "id":"new","status":"completed","output":[{"type":"message","role":"assistant",
            "content":[{"type":"output_text","text":"already generated"}]}]
    });
    for (after_accept, rejection, has_usage) in [
        (false, None, false),
        (true, None, true),
        (true, Some(expired_id()), true),
        (false, Some(billed), true),
        (false, Some(generated), false),
    ] {
        let replays = rejection.is_none();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, runtime) = ws_fixture(&listener);
        let session = ModelSession::default();
        let client = async {
            let context = scoped(&session, "same-scope");
            runtime.complete(prompt(), context.clone()).await.unwrap();
            if replays {
                let response = runtime.complete(follow_up(), context).await.unwrap();
                assert_eq!(response.settlements.len(), 2);
                if has_usage {
                    let receipt: crate::runtime::billing::ModelSubAttemptReceipt =
                        serde_json::from_str(response.settlements[0].content()).unwrap();
                    assert_eq!(receipt.billing.accounting.usage.total_tokens, Some(14));
                    assert!(!receipt.billing.attempt.unwrap().usage_is_terminal);
                }
                assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
                session.close().await.unwrap();
                return;
            }
            let failure = runtime
                .complete(follow_up(), context.clone())
                .await
                .unwrap_err();
            assert_eq!(
                failure.settlements.len(),
                1,
                "uncertain requests are not replayed"
            );
            if has_usage {
                assert_eq!(failure.accounting.usage.total_tokens, Some(14));
                assert_eq!(failure.usage_is_terminal, !after_accept);
            }
            let provider = failure.source.provider_failure_ref().unwrap();
            assert_eq!(provider.context.recovery, ProviderRecovery::None);
            assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
            runtime.complete(follow_up(), context).await.unwrap();
            session.close().await.unwrap();
        };
        let server = async {
            let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
            receive(&mut socket).await;
            send(&mut socket, empty_completion("previous")).await;
            assert_eq!(
                receive(&mut socket).await["previous_response_id"],
                "previous"
            );
            if after_accept {
                send(
                    &mut socket,
                    json!({
                        "type":"response.in_progress",
                        "response":{"id":"new","model":"fixture-model",
                            "usage":{"input_tokens":11,"output_tokens":3,"total_tokens":14}}
                    }),
                )
                .await;
            }
            if let Some(error) = rejection {
                send(&mut socket, error).await;
            }
            drop(socket);
            let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
            // Both safe replay and an explicit next invocation must discard the
            // failed connection and send full frozen input, never the stale ID.
            assert_full(&receive(&mut socket).await);
            send(&mut socket, empty_completion("next")).await;
        };
        bounded(client, server).await;
    }
}

#[tokio::test]
async fn siwc_ws_failed_upgrade_spends_no_inference_and_falls_back_per_session() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = ws_fixture(&listener);
    runtime.run_budget = Some(RunBudget::new(NonZeroU32::new(3), None));
    let session = ModelSession::default();
    let client = async {
        let context = scoped(&session, "same-scope");
        for _ in 0..2 {
            let response = runtime.complete(prompt(), context.clone()).await.unwrap();
            assert_eq!(response.content.as_deref(), Some("fixture output"));
        }
        assert!(session.uses_responses_http_fallback(runtime.connection_fingerprint()));
        let fresh = runtime
            .complete(prompt(), scoped(&ModelSession::default(), "same-scope"))
            .await
            .unwrap();
        assert_eq!(fresh.content.as_deref(), Some("new WS"));
        session.close().await.unwrap();
    };
    let server = async {
        // Return an HTTP upgrade response with an invalid Sec-WebSocket-Accept.
        // The client must not send any WebSocket frame on this connection.
        let (mut socket, headers) = read_handshake(&listener).await;
        assert!(headers.starts_with("GET /v1/responses HTTP/1.1\r\n"));
        socket.get_mut().write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: bad\r\n\r\n").await.unwrap();
        let mut after_upgrade = String::new();
        assert_eq!(socket.read_line(&mut after_upgrade).await.unwrap(), 0);
        for _ in 0..2 {
            let post = super::record(&listener, false).await;
            super::assert_subscription_wire(&post).unwrap();
        }
        let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
        assert_full(&receive(&mut socket).await);
        for event in pl_provider_fixture::responses_text("new WS", "new", "fixture-model") {
            send(&mut socket, event).await;
        }
    };
    bounded(client, server).await;
}

#[tokio::test]
async fn siwc_ws_handshake_auth_permission_and_quota_never_downgrade() {
    for (status, code, kind) in [
        (
            "401 Unauthorized",
            "invalid_api_key",
            ProviderFailureKind::Authentication,
        ),
        (
            "401 Unauthorized",
            "websocket_connection_limit_reached",
            ProviderFailureKind::Authentication,
        ),
        (
            "403 Forbidden",
            "websocket_connection_limit_reached",
            ProviderFailureKind::Authorization,
        ),
        (
            "403 Forbidden",
            "insufficient_permissions",
            ProviderFailureKind::Authorization,
        ),
        (
            "429 Too Many Requests",
            "subscription_sharing_usage_limit_exceeded",
            ProviderFailureKind::Quota,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, runtime) = ws_fixture(&listener);
        let session = ModelSession::default();
        let client = async {
            let failed = runtime
                .complete(prompt(), scoped(&session, "fixture"))
                .await
                .unwrap_err();
            let failure = failed.source.provider_failure_ref().unwrap();
            assert_eq!(failure.kind, kind);
            assert_eq!(failure.context.stage, ProviderFailureStage::Handshake);
            assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
            session.close().await.unwrap();
        };
        let server = async {
            let (mut socket, headers) = read_handshake(&listener).await;
            assert!(headers.starts_with("GET /v1/responses HTTP/1.1\r\n"));
            let body = json!({"error":{"code":code,"message":"denied"}}).to_string();
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        };
        bounded(client, server).await;
    }
}

#[tokio::test]
async fn siwc_ws_never_follows_an_upgrade_redirect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let session = ModelSession::default();
    let client = async {
        let failed = runtime
            .complete(prompt(), scoped(&session, "redirect"))
            .await
            .unwrap_err();
        let failure = failed.source.provider_failure_ref().unwrap();
        assert_eq!(failure.http_status, Some(307));
        assert_eq!(failure.context.stage, ProviderFailureStage::Handshake);
        session.close().await.unwrap();
    };
    let server = async {
        let (mut socket, _) = read_handshake(&listener).await;
        let redirect = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{}/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            other.local_addr().unwrap()
        );
        socket
            .get_mut()
            .write_all(redirect.as_bytes())
            .await
            .unwrap();
    };
    tokio::select! {
        _ = other.accept() => panic!("upgrade redirect followed"),
        () = bounded(client, server) => {}
    }
}

#[tokio::test]
async fn siwc_ws_malformed_frames_after_submission_do_not_trigger_http() {
    for frame in [
        Message::Text("{".into()),
        Message::Binary(vec![0x00].into()),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, runtime) = ws_fixture(&listener);
        let session = ModelSession::default();
        let client = async {
            let failed = runtime
                .complete(prompt(), scoped(&session, "bad-frame"))
                .await
                .unwrap_err();
            assert_eq!(failed.settlements.len(), 1);
            assert_eq!(
                failed.source.provider_failure_ref().unwrap().kind,
                ProviderFailureKind::Protocol
            );
            assert!(!session.uses_responses_http_fallback(runtime.connection_fingerprint()));
            session.close().await.unwrap();
        };
        let server = async {
            let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
            assert_full(&receive(&mut socket).await);
            socket.send(frame).await.unwrap();
        };
        bounded(client, server).await;
    }
}

#[tokio::test]
async fn siwc_ws_cannot_bypass_https_proxy_when_connect_is_rejected() {
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = ws_fixture(&origin);
    // Keep the production HTTPS upgrade destination. Only the fallback POST
    // has a substituted loopback origin; the proxy never forwards either.
    runtime.websocket_fixture_origin = None;
    let route = format!("http://{}", proxy.local_addr().unwrap());
    let matcher = hyper_util::client::proxy::matcher::Matcher::builder().all(route.clone());
    runtime.websocket_proxy = Some(std::sync::Arc::new(matcher.build_strict().unwrap()));
    runtime.http_client = mock_client(Some(&route));
    let session = ModelSession::default();

    let client = async {
        let response = runtime
            .complete(prompt(), scoped(&session, "fixture"))
            .await
            .unwrap();
        assert_eq!(response.content.as_deref(), Some("fixture output"));
        assert!(session.uses_responses_http_fallback(runtime.connection_fingerprint()));
        session.close().await.unwrap();
    };
    let server = async {
        for _ in 0..=crate::runtime::transport_policy::RESPONSES_WEBSOCKET_MAX_RETRIES {
            let (mut tunnel, headers) = read_handshake(&proxy).await;
            assert!(headers.starts_with("CONNECT api.openai.com:443 HTTP/1.1\r\n"));
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            tunnel
                .get_mut()
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        }
        let post = super::record(&proxy, false).await;
        assert!(post.starts_with(&format!(
            "POST http://{}/v1/responses HTTP/1.1\r\n",
            origin.local_addr().unwrap()
        )));
    };
    tokio::select! {
        _ = origin.accept() => panic!("model request bypassed the configured proxy"),
        () = bounded(client, server) => {}
    }
}

fn ws_fixture(listener: &TcpListener) -> (tempfile::TempDir, ModelRuntime) {
    ws_fixture_for(listener, true)
}

fn ws_fixture_for(listener: &TcpListener, subscription: bool) -> (tempfile::TempDir, ModelRuntime) {
    let (temp, mut runtime) = wire_fixture(subscription, listener);
    if !subscription {
        runtime.endpoint.bearer_token = Some("api-key-fixture".into());
        runtime.endpoint.http_headers =
            Some([("x-account-fixture".into(), "account-value".into())].into());
        runtime.model.spec.binding.request.headers =
            [("x-model-fixture".into(), "model-value".into())].into();
    }
    runtime
        .model
        .spec
        .binding
        .set_transport(transport_profile());
    runtime.websocket_fixture_origin = runtime.http_fixture_origin.clone();
    runtime.websocket_proxy = Some(std::sync::Arc::new(
        hyper_util::client::proxy::matcher::Matcher::builder()
            .build_strict()
            .unwrap(),
    ));
    runtime.http_client = mock_client(None);
    (temp, runtime)
}

fn mock_client(proxy: Option<&str>) -> reqwest::Client {
    let builder = crate::runtime::client::inference_http_client()
        .http1_only()
        .no_proxy();
    let builder = if let Some(proxy) = proxy {
        builder.proxy(reqwest::Proxy::all(proxy).unwrap())
    } else {
        builder
    };
    builder.build().unwrap()
}

fn scoped(session: &ModelSession, scope: &str) -> ModelInvocationContext {
    ModelInvocationContext::new(session.clone()).with_prompt_cache_scope(
        PromptCacheScope::conversation(CacheScopeId::for_thread(scope)),
    )
}

fn follow_up() -> CompletionRequest {
    let mut request = prompt();
    // Keep the original prefix and append one canonical input item. The
    // previous fixture response has no output items to add to the prefix.
    request.input.push(request.input[0].clone());
    request
}

async fn upgrade_official(
    listener: &TcpListener,
    subscription: bool,
) -> WebSocketStream<TcpStream> {
    if subscription {
        return upgrade(listener, "synthetic-access").await.0;
    }
    let (stream, _) = listener.accept().await.unwrap();
    codex_socket::accept_hdr_async(stream, |request: &Request, response: Response| {
        let headers = request.headers();
        assert_eq!(request.uri().path(), "/v1/responses");
        assert_eq!(headers["host"], "api.openai.com");
        assert_eq!(
            headers["authorization"].to_str().unwrap(),
            "Bearer api-key-fixture"
        );
        assert_eq!(headers["x-account-fixture"], "account-value");
        assert_eq!(headers["x-model-fixture"], "model-value");
        assert_eq!(
            headers["openai-beta"],
            crate::protocol::RESPONSES_WEBSOCKET_DIALECT
        );
        assert!(
            headers["sec-websocket-extensions"]
                .to_str()
                .unwrap()
                .contains("permessage-deflate")
        );
        Ok(response)
    })
    .await
    .unwrap()
}

async fn upgrade(
    listener: &TcpListener,
    token: &str,
) -> (WebSocketStream<TcpStream>, String, uuid::Uuid) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut affinity = None;
    let socket = codex_socket::accept_hdr_async(stream, |request: &Request, response: Response| {
        let headers = request.headers();
        assert_eq!(request.uri().path(), "/v1/responses");
        assert_eq!(request.uri().query(), None);
        assert_eq!(headers["host"], "api.openai.com");
        assert!(
            headers["authorization"]
                .to_str()
                .ok()
                .is_some_and(|value| value.strip_prefix("Bearer ") == Some(token))
        );
        for forbidden in [
            "openai-beta",
            "user-agent",
            "originator",
            "content-type",
            "sec-websocket-protocol",
        ] {
            assert!(!headers.contains_key(forbidden), "unexpected {forbidden}");
        }
        assert!(
            headers["sec-websocket-extensions"]
                .to_str()
                .unwrap()
                .contains("permessage-deflate")
        );
        let scope = headers["session-id"].to_str().unwrap().to_owned();
        let request_id = headers["x-client-request-id"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        affinity = Some((scope, request_id));
        Ok(response)
    })
    .await
    .unwrap();
    let (scope, request_id) = affinity.unwrap();
    (socket, scope, request_id)
}

async fn receive(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
        panic!("expected response.create text");
    };
    let body: Value = serde_json::from_str(text.as_str()).unwrap();
    assert_eq!(body["type"], "response.create");
    assert_eq!(body["store"], false);
    assert!(body.get("stream").is_none());
    assert!(body.get("stream_id").is_none());
    body
}

fn assert_full(body: &Value) {
    assert!(body.get("previous_response_id").is_none());
    assert!(input_len(body) > 0);
}

fn input_len(body: &Value) -> usize {
    body["input"].as_array().unwrap().len()
}

async fn send(socket: &mut WebSocketStream<TcpStream>, frame: Value) {
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
}

fn empty_completion(id: &str) -> Value {
    json!({
        "type":"response.completed",
        "response":{"id":id,"model":"fixture-model","status":"completed","output":[],
            "usage":{"input_tokens":11,"output_tokens":0,"total_tokens":11}}
    })
}

fn expired_id() -> Value {
    json!({"type":"error","status":400,"error":{
        "code":"previous_response_not_found","param":"previous_response_id","message":"expired"
    }})
}

async fn bounded(client: impl Future<Output = ()>, server: impl Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(client, server);
    })
    .await
    .expect("controlled SIWC wire exchange did not finish");
}

struct RotatingCredential(Arc<Mutex<String>>);

impl BearerCredential for RotatingCredential {
    fn registration_id(&self) -> &str {
        "wire-generation"
    }

    fn workspace_id(&self) -> Option<&str> {
        None
    }

    fn token<'a>(&'a self, resource: &'a str) -> TokenFuture<'a> {
        assert_eq!(resource, super::RESOURCE);
        Box::pin(std::future::ready(Ok(self.0.lock().unwrap().clone())))
    }
}

async fn read_handshake(listener: &TcpListener) -> (BufReader<TcpStream>, String) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
    }
    (reader, headers)
}

#[tokio::test]
async fn oversized_reasoning_is_referenced_on_its_connection_but_never_uploaded() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = ws_fixture(&listener);
    let session = ModelSession::default();
    let client = async {
        let context = scoped(&session, "exact");
        let mut request = prompt();
        let first = runtime
            .complete(request.clone(), context.clone())
            .await
            .unwrap();
        let isolation =
            crate::runtime::binding_cache_namespace(runtime.account_id(), runtime.endpoint());
        request
            .append_response_from(&first, Some(&isolation))
            .unwrap();
        request.input.push(request.input[0].clone());
        let mut markers = crate::runtime::responses_websocket::replay_identities(&request);
        assert_eq!(markers.len(), 1);
        crate::runtime::responses_websocket::preview_replay(
            &runtime,
            &session,
            &request,
            context.prompt_cache_scope.clone().unwrap(),
            &mut markers,
        )
        .await;
        assert!(markers[0].referenced);
        let receipt = runtime
            .complete(request.clone(), context.clone())
            .await
            .unwrap();
        assert_eq!(receipt.orchestration.continuation_used, 1);
        request.input.push(request.input[0].clone());
        request.replay_spans[0].output[0]["id"] = json!("different");
        request.replay_spans[0].output[0]["encrypted_content"] = json!("changed");
        let mut markers = crate::runtime::responses_websocket::replay_identities(&request);
        crate::runtime::responses_websocket::preview_replay(
            &runtime,
            &session,
            &request,
            context.prompt_cache_scope.clone().unwrap(),
            &mut markers,
        )
        .await;
        assert!(!markers[0].referenced);
        let receipt = runtime.complete(request, context).await.unwrap();
        assert_eq!(receipt.orchestration.continuation_used, 0);
        session.close().await.unwrap();
    };
    let server = async {
        let (mut socket, _, _) = upgrade(&listener, "synthetic-access").await;
        assert_full(&receive(&mut socket).await);
        let mut frame = empty_completion("large");
        let mut output:Vec<_>=(0..674).map(|i|json!({"id":format!("rs-{i}"),"type":"reasoning","summary":[],"encrypted_content":"q".repeat(4100)})).collect();
        output.push(json!({"type":"message","role":"assistant","id":"msg","status":"completed","content":[{"type":"output_text","text":"visible","annotations":[]}]}));
        frame["response"]["output"] = Value::Array(output);
        send(&mut socket, frame).await;
        let suffix = receive(&mut socket).await;
        assert_eq!(suffix["previous_response_id"], "large");
        assert_eq!(input_len(&suffix), 1);
        send(&mut socket, empty_completion("next")).await;
        let full = receive(&mut socket).await;
        assert!(full.get("previous_response_id").is_none());
        assert!(!full["input"].to_string().contains("encrypted_content"));
        assert!(full["input"].to_string().contains("visible"));
        send(&mut socket, empty_completion("done")).await;
    };
    bounded(Box::pin(client), Box::pin(server)).await;
}
