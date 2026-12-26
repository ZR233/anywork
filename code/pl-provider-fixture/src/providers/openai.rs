use axum::{
    Json,
    extract::ws::{Message, WebSocket},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    ANSWER, Behavior, Dialect, Model, Operation, Provider, ProviderSet, Rejection, TOOL_CALL_ID,
    TOOL_NAME,
    request::{self, Continuation, Generation},
};
use crate::{
    RealtimeToolCall,
    protocol::{
        chat, responses, responses_reasoning_text, responses_reasoning_tool_calls, responses_text,
        responses_tool_calls,
    },
    transport::{SseEnd, peer_disconnected, sse_reply},
};

const ID: &str = "fixture-provider-response";
const THOUGHT: &str = "Fixture provider reasoning.";
const ARGUMENTS: &str = r#"{"targets":["one","two"]}"#;
const GLM_ARGUMENTS: &str = r#"{"targets":"[\"one\",\"two\"]"}"#;

pub(super) fn http(
    provider: &Provider,
    model: &Model,
    operation: Operation,
    request: &Generation,
    stopping: CancellationToken,
) -> Result<Response, Rejection> {
    let tool_call = request.returns_tool_call(provider.behavior)?;
    match operation {
        Operation::ChatCompletions => Ok(chat_reply(
            provider.dialect,
            model,
            request,
            tool_call,
            stopping,
        )),
        Operation::ResponsesHttp if request.stream => Ok(sse_reply(
            response_events(ID, provider.dialect, model, tool_call),
            SseEnd::Eof,
            stopping,
        )),
        Operation::ResponsesHttp => Ok(responses_reply(provider.dialect, model, tool_call)),
        _ => Err(Rejection::UnknownRoute),
    }
}

fn chat_reply(
    dialect: Dialect,
    model: &Model,
    request: &Generation,
    tool_call: bool,
    stopping: CancellationToken,
) -> Response {
    let reasoning = (dialect == Dialect::MiniMax && model.reasoning).then_some(THOUGHT);
    let answer = chat::Answer {
        assistant_role: true,
        content: (!tool_call).then_some(ANSWER),
        reasoning_content: reasoning,
        tool_calls: tool_call
            .then_some(chat::ToolCall {
                id: TOOL_CALL_ID,
                name: TOOL_NAME,
                arguments: ARGUMENTS,
            })
            .into_iter()
            .collect(),
    };
    let usage = if dialect == Dialect::MiniMax {
        chat::Usage::new(12, 8).cached(4).reasoning(3)
    } else {
        chat::Usage::new(12, 8)
    };
    let wire_name = model.wire_name();
    if !request.stream {
        return Json(chat::completion(ID, wire_name, &answer, usage)).into_response();
    }
    let finish = if tool_call {
        chat::Finish::ToolCalls
    } else {
        chat::Finish::Stop
    };
    let mut frames = vec![
        chat::chunk(ID, Some(wire_name), Some(0), &answer),
        chat::finish(ID, Some(wire_name), Some(0), finish),
    ];
    if request.include_usage {
        frames.push(chat::usage_chunk(ID, Some(wire_name), usage));
    }
    sse_reply(frames, SseEnd::Done, stopping)
}

fn response_events(id: &str, dialect: Dialect, model: &Model, tool_call: bool) -> Vec<Value> {
    let wire_name = model.wire_name();
    if dialect == Dialect::DeepSeek && model.reasoning {
        return deepseek_events(id, wire_name, tool_call);
    }
    let reasoning = dialect == Dialect::Xai && model.reasoning;
    if tool_call {
        let call = tool(dialect);
        if reasoning {
            responses_reasoning_tool_calls(&[THOUGHT], id, wire_name, &[call])
        } else {
            responses_tool_calls(id, wire_name, &[call])
        }
    } else if reasoning {
        responses_reasoning_text(&[THOUGHT], &[ANSWER], id, wire_name)
    } else {
        responses_text(ANSWER, id, wire_name)
    }
}

fn deepseek_events(id: &str, model: &str, tool_call: bool) -> Vec<Value> {
    const REASONING_ID: &str = "fixture-deepseek-reasoning";
    const MESSAGE_ID: &str = "fixture-deepseek-answer";
    let reasoning = [responses::Part::reasoning(THOUGHT)];
    let mut events = vec![
        responses::created(id, Some(model)),
        responses::added(
            Some(0),
            responses::Item::reasoning(REASONING_ID, None, Some(&[]), None),
        ),
        responses::reasoning_delta(REASONING_ID, Some(0), 0, THOUGHT),
        responses::done(
            Some(0),
            responses::Item::reasoning(REASONING_ID, None, Some(&reasoning), None),
        ),
    ];
    if tool_call {
        events.extend(responses::tool_call_events(1, &[tool(Dialect::DeepSeek)]));
    } else {
        events.extend([
            responses::added(
                Some(1),
                responses::Item::message(Some(MESSAGE_ID), None, &[]),
            ),
            responses::text_delta(MESSAGE_ID, Some(1), Some(0), ANSWER),
            responses::done(
                Some(1),
                responses::Item::message(Some(MESSAGE_ID), None, &[responses::Part::text(ANSWER)]),
            ),
        ]);
    }
    events.push(responses::completed(
        id,
        Some(model),
        None,
        Some(responses::Usage::new(11, 5).cached(2).reasoning(3)),
    ));
    events
}

fn tool(dialect: Dialect) -> RealtimeToolCall<'static> {
    RealtimeToolCall {
        item_id: "fixture-tool-item",
        call_id: TOOL_CALL_ID,
        name: TOOL_NAME,
        arguments: if dialect == Dialect::Glm {
            GLM_ARGUMENTS.into()
        } else {
            ARGUMENTS.into()
        },
    }
}

fn responses_reply(dialect: Dialect, model: &Model, tool_call: bool) -> Response {
    let call = tool(dialect);
    let parts = [responses::Part::text(ANSWER)];
    let mut item = if tool_call {
        responses::Item::tool_call(&call, Some(&call.arguments))
    } else {
        responses::Item::message(Some("fixture-message"), None, &parts)
    };
    item.status = Some(responses::Status::Completed);
    Json(responses::completion(
        ID,
        model.wire_name(),
        &[item.json()],
        responses::Usage::new(11, 5).with_total(),
    ))
    .into_response()
}

pub(super) fn compact(model: &Model, stopping: CancellationToken) -> Response {
    let wire_name = model.wire_name();
    sse_reply(
        vec![
            responses::created(ID, Some(wire_name)),
            responses::done(
                Some(0),
                responses::Item::compaction("fixture-provider-checkpoint"),
            ),
            responses::completed(
                ID,
                Some(wire_name),
                None,
                Some(responses::Usage::new(20, 3)),
            ),
        ],
        SseEnd::Eof,
        stopping,
    )
}

pub(super) fn image() -> Response {
    // One opaque one-pixel PNG, embedded so no host data is read.
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";
    Json(json!({"created":1,"data":[{"b64_json":PNG}]})).into_response()
}

pub(super) async fn websocket(mut socket: WebSocket, set: ProviderSet, provider: String) {
    let provider = &set.data.providers[&provider];
    let mut previous = None;
    let mut response_number = 0_u64;
    while let Some(message) = socket.recv().await {
        let message = match message {
            Ok(message) => message,
            Err(error) => {
                if !peer_disconnected(&error) {
                    set.record(
                        Some(provider),
                        Some(Operation::ResponsesWebSocket),
                        None,
                        StatusCode::BAD_REQUEST,
                        true,
                    );
                }
                break;
            }
        };
        let Message::Text(message) = message else {
            if matches!(message, Message::Close(_)) {
                break;
            }
            if matches!(message, Message::Binary(_)) {
                let error = Rejection::InvalidRequest;
                set.record(
                    Some(provider),
                    Some(Operation::ResponsesWebSocket),
                    None,
                    error.status(),
                    true,
                );
                if send_rejection(&mut socket, error).await.is_err() {
                    break;
                }
            }
            continue;
        };
        let operation = Operation::ResponsesWebSocket;
        let request =
            request::decode_websocket(provider.dialect, message.as_bytes(), previous.as_ref());
        let model = request
            .as_ref()
            .map_err(|error| *error)
            .and_then(|request| provider.model(&request.model, operation));
        let reply = model.and_then(|model| {
            let request = request.as_ref().map_err(|error| *error)?;
            let tool = request.returns_tool_call(provider.behavior)?;
            Ok(if matches!(provider.behavior, Behavior::ProviderError) {
                vec![responses::failed(
                    Some(ID),
                    "insufficient_quota",
                    "Fixture WebSocket quota depleted",
                )]
            } else {
                response_number += 1;
                let response_id = format!("{ID}-{response_number}");
                let events = response_events(&response_id, provider.dialect, model, tool);
                previous = Some(Continuation {
                    response_id,
                    model: model.wire_name(),
                    awaiting_tool: tool,
                });
                events
            })
        });
        match reply {
            Ok(events) => {
                set.record(
                    Some(provider),
                    Some(operation),
                    model.ok(),
                    StatusCode::OK,
                    false,
                );
                for event in events {
                    if socket
                        .send(Message::Text(event.to_string().into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Err(error) => {
                set.record(
                    Some(provider),
                    Some(operation),
                    model.ok(),
                    error.status(),
                    true,
                );
                if send_rejection(&mut socket, error).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn send_rejection(socket: &mut WebSocket, rejection: Rejection) -> Result<(), axum::Error> {
    let event = responses::failed(None, "invalid_request_error", rejection.message());
    socket.send(Message::Text(event.to_string().into())).await
}
