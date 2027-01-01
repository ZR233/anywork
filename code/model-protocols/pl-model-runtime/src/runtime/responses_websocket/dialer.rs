//! Delegate DNS, dual-stack racing and socket setup to the HTTP connector.
//! The WebSocket client remains responsible for TLS and the upgrade.
use codex_socket::tungstenite::{
    Error as WebSocketError,
    handshake::client::{Request, Response},
};
use codex_socket::{MaybeTlsStream, WebSocketStream, client_async_tls_with_config};
use hyper_util::client::legacy::connect::HttpConnector;
use std::{io, time::Duration};
use tokio::net::TcpStream;
use tower_service::Service;

pub(super) async fn connect(
    request: Request,
    url: &reqwest::Url,
) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, Response), WebSocketError> {
    let mut destination = url.clone();
    destination
        .set_scheme(if url.scheme() == "wss" {
            "https"
        } else {
            "http"
        })
        .map_err(|()| WebSocketError::Io(io::Error::other("invalid websocket scheme")))?;
    let mut connector = HttpConnector::new();
    connector.enforce_http(false);
    connector.set_happy_eyeballs_timeout(Some(Duration::from_millis(250)));
    let stream = connector
        .call(destination.as_str().parse()?)
        .await
        .map_err(|error| WebSocketError::Io(io::Error::other(error)))?
        .into_inner();
    client_async_tls_with_config(request, stream, Some(websocket_config()), None).await
}

pub(super) fn websocket_config() -> responses_frames::protocol::WebSocketConfig {
    let mut config = responses_frames::protocol::WebSocketConfig::default();
    config.extensions.permessage_deflate = Some(Default::default());
    config
}
