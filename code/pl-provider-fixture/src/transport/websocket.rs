use super::http::{Violation, reject};
use crate::protocol::responses;
use crate::{
    AppState, INVALID_FUNCTION_OUTPUT, MatchError, Reply, WebSocketAction, handshake_status,
    match_step,
};
use anyhow::Result;
use axum::body::Bytes;
use axum::extract::ws::{Message as WsMessage, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

pub(crate) async fn websocket_route(
    State(state): State<AppState>,
    method: axum::http::Method,
    axum::Extension(upgrades): axum::Extension<tokio_util::task::TaskTracker>,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    let Ok(upgrade) = upgrade else {
        return reject(&state, method.as_str(), "/v1/responses", Violation::Upgrade);
    };
    if let Some(status) = handshake_status(&state) {
        return status.into_response();
    }
    let guard = upgrades.token();
    upgrade
        .max_message_size(state.request_body_limit)
        .on_upgrade(move |socket| async move {
            let _guard = guard;
            tokio::select! {
                () = state.stopping.cancelled() => {},
                () = websocket(socket, &state) => {},
            }
        })
}

async fn websocket(mut socket: WebSocket, state: &AppState) {
    while let Some(body) = receive(&mut socket, state).await {
        let actions = match match_step(state, "WS", "/v1/responses", &body) {
            Ok(Reply::WebSocket(events)) => {
                events.into_iter().map(WebSocketAction::Event).collect()
            }
            Ok(Reply::WebSocketScript(actions)) => actions,
            Err(MatchError::InvalidFunctionOutput) => {
                let _ = socket.send(WsMessage::Text(json!({"type":"error","status":400,"error":{"code":"invalid_value","message":INVALID_FUNCTION_OUTPUT}}).to_string().into())).await;
                return;
            }
            _ => {
                let _ = socket
                    .send(WsMessage::Text(
                        responses::failed(None, "fixture_mismatch", "unexpected request")
                            .to_string()
                            .into(),
                    ))
                    .await;
                return;
            }
        };
        if !send_actions(&mut socket, actions, state).await {
            return;
        }
    }
}

async fn receive(socket: &mut WebSocket, state: &AppState) -> Option<Value> {
    loop {
        let violation = match socket.recv().await? {
            Ok(WsMessage::Text(text)) => match serde_json::from_str(&text) {
                Ok(value) => return Some(value),
                Err(_) => Violation::InvalidJson,
            },
            Ok(WsMessage::Close(_)) => return None,
            Ok(WsMessage::Ping(_) | WsMessage::Pong(_)) => continue,
            Ok(WsMessage::Binary(_)) => Violation::Frame,
            Err(error) => {
                if peer_disconnected(&error) {
                    return None;
                }
                Violation::Frame
            }
        };
        reject(state, "WS", "/v1/responses", violation);
        return None;
    }
}

/// A cancelled request can drop TCP before completing the close handshake.
/// Framing, capacity and UTF-8 errors must remain visible to verification.
pub(crate) fn peer_disconnected(error: &axum::Error) -> bool {
    use std::error::Error as _;
    use tungstenite::{Error, error::ProtocolError};
    matches!(
        error.source().and_then(|e| e.downcast_ref::<Error>()),
        Some(
            Error::ConnectionClosed
                | Error::AlreadyClosed
                | Error::Io(_)
                | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)
        )
    )
}

async fn send_actions(
    socket: &mut WebSocket,
    actions: Vec<WebSocketAction>,
    state: &AppState,
) -> bool {
    for action in actions {
        let frame = match action {
            WebSocketAction::Event(event) => WsMessage::Text(event.to_string().into()),
            WebSocketAction::RawText(text) => WsMessage::Text(text.into()),
            WebSocketAction::Ping => WsMessage::Ping(Bytes::from_static(b"fixture")),
            WebSocketAction::Close { code, reason } => {
                let _ = socket
                    .send(WsMessage::Close(Some(axum::extract::ws::CloseFrame {
                        code,
                        reason: reason.into(),
                    })))
                    .await;
                return false;
            }
            WebSocketAction::Disconnect => return false,
            WebSocketAction::Barrier { reached, release } => {
                reached.cancel();
                tokio::select! {
                    biased;
                    () = release.cancelled() => {},
                    early = receive(socket, state) => {
                        if early.is_some() {
                            reject(state, "WS", "/v1/responses", Violation::OutOfOrder);
                        }
                        return false;
                    }
                }
                continue;
            }
        };
        if socket.send(frame).await.is_err() {
            return false;
        }
    }
    true
}
