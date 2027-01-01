use codex_socket::tungstenite::handshake::client::generate_key;
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::connect::proxy::Tunnel;
use hyper_util::client::proxy::matcher::Matcher;
use hyper_util::rt::TokioIo;
use pl_model_wire::protocol::chatgpt::{RESOURCE, validate_websocket_request};
use pl_model_wire::provider_error::{ErrorPolicyBinding, transport_failure};
use pl_model_wire::transport::RequestDiagnostics;
use pl_protocol::{ProviderFailureStage, PureError, Result};
use reqwest::header::{CONNECTION, HOST, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE};
use reqwest::{Client, Request, Version};
use tower_service::Service;

use super::error::{handshake_error, handshake_timeout_error};
use crate::protocol::ProtocolEndpoint;
use crate::runtime::session::ResponsesWebSocketConnection;
use crate::runtime::transport_policy::RESPONSES_WEBSOCKET_CONNECT_TIMEOUT;

pub(super) fn handshake_request(
    client: &Client,
    endpoint: &ProtocolEndpoint,
    token: Option<&str>,
    model_headers: &std::collections::HashMap<String, String>,
) -> Result<Request> {
    let request = client
        .get(format!("{RESOURCE}/responses"))
        .version(Version::HTTP_11)
        .headers(endpoint.request_headers(token, model_headers)?)
        .header(HOST, "api.openai.com")
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header(SEC_WEBSOCKET_VERSION, "13")
        .header(SEC_WEBSOCKET_KEY, generate_key())
        .build()
        .map_err(crate::runtime::transport::reqwest_error_to_pure)?;
    validate_websocket_request(&request)?;
    Ok(request)
}

/// Route using the HTTPS destination before the WebSocket upgrade. The
/// subscription headers are only sent over the inner, verified connection.
pub(super) async fn connect(
    proxy: &Matcher,
    request: Request,
    error_policy: ErrorPolicyBinding<'_>,
    diagnostics: &RequestDiagnostics,
) -> Result<ResponsesWebSocketConnection> {
    use tracing::instrument::WithSubscriber;
    let open = async {
        let uri: responses_frames::http::Uri = request
            .url()
            .as_str()
            .parse()
            .map_err(|_| PureError::ConfigError("invalid subscription URI".into()))?;
        let connector = || {
            HttpsConnectorBuilder::new()
                .with_provider_and_platform_verifier(rustls::crypto::aws_lc_rs::default_provider())
                .map(|builder| builder.https_or_http().enable_http1())
                .map_err(|_| {
                    PureError::ConfigError("cannot load platform certificate verifier".into())
                })
        };
        let mut handshake = responses_frames::handshake::client::Request::new(());
        *handshake.uri_mut() = "wss://api.openai.com/v1/responses"
            .parse()
            .expect("fixed subscription URI");
        *handshake.headers_mut() = request.headers().clone();
        let config = Some(super::dialer::websocket_config());
        let result = match proxy.intercept(&uri) {
            Some(route) => {
                let mut tunnel = Tunnel::new(route.uri().clone(), connector()?.build());
                if let Some(auth) = route.basic_auth() {
                    tunnel = tunnel.with_auth(auth.clone());
                }
                let stream = connector()?
                    .wrap_connector(tunnel)
                    .call(uri)
                    .await
                    .map_err(|_| {
                        transport_failure(
                            ProviderFailureStage::Handshake,
                            "WebSocket proxy connection failed",
                        )
                    })?;
                codex_socket::client_async_with_config(handshake, TokioIo::new(stream), config)
                    .await
                    .map(|(stream, response)| {
                        ResponsesWebSocketConnection::new(stream).with_headers(response.headers())
                    })
            }
            None => {
                let stream = connector()?.build().call(uri).await.map_err(|_| {
                    transport_failure(
                        ProviderFailureStage::Handshake,
                        "WebSocket connection failed",
                    )
                })?;
                codex_socket::client_async_with_config(handshake, TokioIo::new(stream), config)
                    .await
                    .map(|(stream, response)| {
                        ResponsesWebSocketConnection::new(stream).with_headers(response.headers())
                    })
            }
        };
        result.map_err(|error| handshake_error(error, error_policy, diagnostics))
    };
    // The underlying library can trace the serialized handshake.
    tokio::time::timeout(
        RESPONSES_WEBSOCKET_CONNECT_TIMEOUT,
        Box::pin(open.with_subscriber(tracing::Dispatch::none())),
    )
    .await
    .map_err(handshake_timeout_error)?
}
