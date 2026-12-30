use std::sync::{Arc, Mutex, mpsc as blocking};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, ByteStreams, Client, Error as RpcError, ErrorCode};
use tokio::sync::{mpsc, oneshot};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use crate::auth::CleanupBudget;
use crate::session::inbound::CAPACITY;
use crate::session::schema::*;
use crate::session::{self, EntryChange, Error, Event, ObservedToolCall, OpenSetup};

#[derive(Clone, Copy)]
enum Scenario {
    Slow,
    Eof,
    Panic,
    Overflow,
    CloseThenOverflow,
}

#[tokio::test]
async fn a_slow_session_preserves_wire_order_without_blocking_a_sibling() {
    exercise(Scenario::Slow, false).await;
}

#[tokio::test]
async fn eof_drains_an_already_received_reply_before_retiring_the_session() {
    exercise(Scenario::Eof, false).await;
}

#[tokio::test]
async fn a_panicking_permission_hook_fails_only_its_session_and_settles_responders() {
    exercise(Scenario::Panic, false).await;
}

#[tokio::test]
async fn a_full_inbound_queue_fails_only_its_session_and_settles_responders() {
    exercise(Scenario::Overflow, false).await;
}

#[tokio::test]
async fn remote_close_rejection_survives_inbound_queue_failure() {
    exercise(Scenario::Overflow, true).await;
}

#[tokio::test]
async fn rejection_of_an_already_sent_close_survives_inbound_queue_failure() {
    exercise(Scenario::CloseThenOverflow, true).await;
}

#[tokio::test]
async fn unanswered_close_stays_unfinished_after_inbound_queue_failure() {
    exercise(Scenario::CloseThenOverflow, false).await;
}

async fn exercise(scenario: Scenario, reject_a_close: bool) {
    tokio::time::timeout(Duration::from_secs(8), async {
        let close_first = matches!(scenario, Scenario::CloseThenOverflow);
        let (prompts, mut prompt_requests) = mpsc::channel(2);
        let (closes, mut close_requests) = mpsc::channel(2);
        let (held_closes, mut held_close_requests) = mpsc::channel(1);
        let peer = Agent
            .v1()
            .on_receive_request(
                async |_: InitializeRequest,
                       reply: Responder<InitializeResponse>,
                       _: ConnectionTo<Client>| {
                    reply.respond(
                        InitializeResponse::new(ProtocolVersion::V1).agent_capabilities(
                            AgentCapabilities::new().session_capabilities(
                                SessionCapabilities::new().close(SessionCloseCapabilities::new()),
                            ),
                        ),
                    )
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async |request: NewSessionRequest,
                       reply: Responder<NewSessionResponse>,
                       _: ConnectionTo<Client>| {
                    reply.respond(NewSessionResponse::new(
                        request.cwd.to_string_lossy().into_owned(),
                    ))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: PromptRequest, reply: Responder<PromptResponse>, _: ConnectionTo<Client>| {
                    prompts.try_send((request.session_id, reply)).expect("one prompt per session");
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: CloseSessionRequest, reply: Responder<CloseSessionResponse>, _: ConnectionTo<Client>| {
                    let is_a = request.session_id.to_string() == "/a";
                    closes.try_send(request.session_id).expect("one close per session");
                    if is_a && close_first {
                        held_closes.try_send(reply).expect("one pending close for A");
                        Ok(())
                    } else if is_a && reject_a_close {
                        reply.respond_with_error(RpcError::method_not_found())
                    } else {
                        reply.respond(CloseSessionResponse::new())
                    }
                },
                agent_client_protocol::on_receive_request!(),
            );
        let (outgoing, peer_read) = tokio::io::duplex(64 * 1024);
        let (peer_write, incoming) = tokio::io::duplex(64 * 1024);
        let (ready, cx) = oneshot::channel();
        let peer = tokio::spawn(peer.connect_with(
            ByteStreams::new(peer_write.compat_write(), peer_read.compat()),
            async move |cx| {
                let _ = ready.send(cx.clone());
                cx.incoming_closed().await;
                Ok(())
            },
        ));
        let cleanup = || CleanupBudget::new(Duration::from_secs(2));
        let (connection, driver) = super::channel(None, cleanup());
        let sdk = tokio::spawn(driver.run(outgoing, incoming));
        let open = |cwd: &str| session::OpenRequest {
            cwd: cwd.into(),
            intent: session::Open::New,
            cleanup: cleanup(),
            on_text_performance: None,
            statistics: None,
            expected_server_version: None,
            prepare: None,
        };

        let (entered, blocked) = oneshot::channel();
        let (release, barrier) = blocking::channel();
        let gate = Mutex::new(Some((entered, barrier)));
        let (a, mut events_a, driver_a) = session::channel(session::OpenRequest {
            prepare: Some(Arc::new(move |_| {
                let mut gate = gate.lock().unwrap().take();
                Box::pin(async move {
                Ok(OpenSetup {
                    project_observed_tool_call: Some(Box::new(move |_, call| {
                        let id = match call {
                            ObservedToolCall::Call(call) => &call.tool_call_id,
                            ObservedToolCall::Update(update) => &update.tool_call_id,
                        };
                        if id.0.as_ref() == "gate" {
                            let (entered, barrier) = gate.take().expect("one controlled callback");
                            entered.send(()).unwrap();
                            barrier.recv().expect("test releases the callback");
                            assert!(!matches!(scenario, Scenario::Panic), "injected callback panic");
                        }
                        false
                    })),
                    ..OpenSetup::default()
                })
                })
            })),
            ..open("/a")
        });
        let (b, mut events_b, driver_b) = session::channel(open("/b"));
        let join_a = tokio::spawn(driver_a.run(connection.clone()));
        let join_b = tokio::spawn(driver_b.run(connection.clone()));
        let cx = cx.await.unwrap();
        let a_id = a.opened().await.unwrap();
        let b_id = b.opened().await.unwrap();
        let run_a = a.submit(vec![text("ask A")]).await.unwrap();
        let (id, reply_a) = prompt_requests.recv().await.unwrap();
        assert_eq!(id, a_id);
        let run_b = b.submit(vec![text("ask B")]).await.unwrap();
        let (id, reply_b) = prompt_requests.recv().await.unwrap();
        assert_eq!(id, b_id);

        let mut reply_a = Some(reply_a);
        let mut held_close = None;
        if close_first {
            reply_a.take().unwrap().respond(PromptResponse::new(StopReason::EndTurn)).unwrap();
            assert_completed(&mut events_a, run_a, "").await;
            a.close().await.unwrap();
            held_close = Some(held_close_requests.recv().await.expect("A's close reached the peer"));
            assert_eq!(close_requests.recv().await, Some(a_id.clone()));
        }

        let mut abandoned = Vec::new();
        if matches!(scenario, Scenario::Panic | Scenario::Overflow) {
            abandoned.push(cx.send_request(permission(&a_id, "pending")).block_task());
            let _ = next_permission(&mut events_a).await;
        }
        if matches!(scenario, Scenario::Panic) {
            abandoned.push(cx.send_request(permission(&a_id, "gate")).block_task());
        } else {
            cx.send_notification(SessionNotification::new(
                a_id.clone(),
                SessionUpdate::ToolCall(ToolCall::new("gate", "Blocked projection")),
            )).unwrap();
        }
        blocked.await.unwrap();
        match scenario {
            Scenario::Slow | Scenario::Eof => {
                update(&cx, &a_id, "first");
                update(&cx, &a_id, " last");
                reply_a.take().unwrap().respond(PromptResponse::new(StopReason::EndTurn)).unwrap();
            }
            Scenario::Panic | Scenario::Overflow | Scenario::CloseThenOverflow => {
                abandoned.push(cx.send_request(permission(&a_id, "queued")).block_task());
                if !matches!(scenario, Scenario::Panic) {
                    for _ in 0..=CAPACITY {
                        update(&cx, &a_id, "backlog");
                    }
                    abandoned.push(cx.send_request(permission(&a_id, "refused")).block_task());
                }
                if let Some(reply) = reply_a.take() {
                    reply.respond(PromptResponse::new(StopReason::EndTurn)).unwrap();
                }
                if close_first && reject_a_close {
                    held_close.take().unwrap().respond_with_error(RpcError::method_not_found()).unwrap();
                }
            }
        }

        // B's permission reply proves the shared SDK processed the preceding
        // overflow and, if sent, the rejection, while A is still blocked.
        let allowance = cx.send_request(permission(&b_id, "independent")).block_task();
        let permission_id = next_permission(&mut events_b).await;
        b.answer_permission(permission_id, Some("allow".into()), false).await.unwrap();
        assert!(matches!(
            allowance.await.unwrap().outcome,
            RequestPermissionOutcome::Selected(selection) if selection.option_id.0.as_ref() == "allow"
        ));
        update(&cx, &b_id, "B is independent");
        reply_b.respond(PromptResponse::new(StopReason::EndTurn)).unwrap();
        assert_completed(&mut events_b, run_b, "B is independent").await;
        assert_eq!(*a.completion_changes().borrow(), u64::from(close_first));
        if matches!(scenario, Scenario::Eof) {
            peer.abort();
            assert!(peer.await.unwrap_err().is_cancelled());
            // The reply was dispatched before B's permission, and now EOF
            // has reached the host while A has yet to apply that reply.
            connection.cancelled().await;
            release.send(()).unwrap();
            assert_completed(&mut events_a, run_a, "first last").await;
            let exit = join_a.await.unwrap();
            assert!(matches!(exit.reason, session::ExitReason::IncomingClosed));
            assert!(exit.unfinished_prompt.is_none());
            assert!(!exit.cleanup_timed_out);
            join_b.await.unwrap();
            assert!(matches!(sdk.await.unwrap().result, Err(Error::Closed)));
            return;
        }
        release.send(()).unwrap();

        if matches!(scenario, Scenario::Slow) {
            assert_completed(&mut events_a, run_a, "first last").await;
            a.close().await.unwrap();
            let exit = join_a.await.unwrap();
            assert!(exit.close_error.is_none());
        } else {
            for receipt in abandoned {
                assert!(matches!(
                    receipt.await.unwrap().outcome,
                    RequestPermissionOutcome::Cancelled
                ));
            }
            let expected = match scenario {
                Scenario::Panic => "ACP session callback panicked",
                Scenario::Overflow | Scenario::CloseThenOverflow => "ACP session inbound queue overloaded",
                Scenario::Slow | Scenario::Eof => unreachable!(),
            };
            loop {
                match events_a.recv().await.expect("explicit session failure") {
                    Event::Failed(Error::Rpc(error)) => {
                        assert_eq!(error.message, expected);
                        break;
                    }
                    Event::Completed(done) => panic!("incomplete stream produced {done:?}"),
                    _ => {}
                }
            }
            let exit = join_a.await.unwrap();
            assert_eq!(exit.unfinished_prompt, (!close_first).then_some(run_a));
            assert_eq!(exit.last_completed.is_some(), close_first);
            match exit.close_error {
                Some(Error::Rpc(error)) if reject_a_close => {
                    assert_eq!(error.code, ErrorCode::METHOD_NOT_FOUND);
                }
                None if !reject_a_close => {}
                error => panic!("unexpected close result: {error:?}"),
            }
            assert!(matches!(exit.sdk_error, Some(error) if error.message == expected));
            let no_reply = close_first && !reject_a_close;
            assert_eq!(exit.unfinished_controls, no_reply);
            assert_eq!(exit.cleanup_timed_out, no_reply);
            drop(held_close);
            a.statistics_settled().await;
        }
        if !close_first {
            assert_eq!(close_requests.recv().await, Some(a_id));
        }

        // The sibling lease remains usable *after* A's driver has joined.
        let next = b.submit(vec![text("second B")]).await.unwrap();
        let (id, reply) = prompt_requests.recv().await.unwrap();
        assert_eq!(id, b_id);
        reply.respond(PromptResponse::new(StopReason::EndTurn)).unwrap();
        assert_completed(&mut events_b, next, "").await;
        b.close().await.unwrap();
        assert!(join_b.await.unwrap().close_error.is_none());
        assert_eq!(close_requests.recv().await, Some(b_id));
        connection.cancel();
        assert!(sdk.await.unwrap().result.is_ok());
        peer.await.unwrap().unwrap();
        assert!(close_requests.try_recv().is_err(), "close must not be reissued");
    })
    .await
    .expect("shared connection, original session drivers and permission responders settled");
}

fn text(text: &str) -> ContentBlock {
    ContentBlock::Text(TextContent::new(text))
}

fn update(cx: &ConnectionTo<Client>, id: &SessionId, content: &str) {
    cx.send_notification(SessionNotification::new(
        id.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(text(content))),
    ))
    .unwrap();
}

fn permission(id: &SessionId, tool: &'static str) -> RequestPermissionRequest {
    RequestPermissionRequest::new(
        id.clone(),
        ToolCallUpdate::new(tool, ToolCallUpdateFields::new()),
        vec![PermissionOption::new(
            "allow",
            "Allow",
            PermissionOptionKind::AllowOnce,
        )],
    )
}

async fn next_permission(observer: &mut session::Observer) -> session::PermissionId {
    loop {
        match observer.recv().await.expect("live observer") {
            Event::Permission { id, .. } => return id,
            Event::Failed(error) => panic!("unexpected session failure: {error}"),
            _ => {}
        }
    }
}

async fn assert_completed(observer: &mut session::Observer, run: session::RunId, summary: &str) {
    let mut displayed = String::new();
    loop {
        match observer.recv().await.expect("prompt completion") {
            Event::EntryPage { changes } => {
                for change in changes {
                    if let EntryChange::Message {
                        kind: session::EntryKind::Text,
                        chunks,
                        ..
                    } = change
                    {
                        for chunk in chunks {
                            if let ContentBlock::Text(text) = chunk.content {
                                displayed.push_str(&text.text);
                            }
                        }
                    }
                }
            }
            Event::Completed(done) => {
                assert_eq!(done.run, run);
                assert!(done.local_stop.is_none());
                assert_eq!(
                    displayed, summary,
                    "updates must be visible before completion"
                );
                assert_eq!(done.summary, summary);
                assert!(
                    done.result
                        .is_ok_and(|result| result.stop_reason == StopReason::EndTurn)
                );
                return;
            }
            Event::Failed(error) => {
                panic!("unexpected session failure after {displayed:?}: {error}")
            }
            _ => {}
        }
        assert!(summary.starts_with(&displayed));
    }
}
