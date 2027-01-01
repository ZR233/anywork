//! Open WebSocket upgrades through the platform-verified Hyper connector.
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::connect::proxy::Tunnel;
use hyper_util::client::proxy::matcher::Matcher;
use hyper_util::rt::TokioIo;
use pl_model_wire::provider_error::{ErrorPolicyBinding, transport_failure};
use pl_model_wire::transport::RequestDiagnostics;
use pl_protocol::{ProviderFailureStage, PureError, Result};
use responses_frames::handshake::client::Request;
use tower_service::Service;
use tracing::instrument::WithSubscriber;

use super::error::{handshake_error, handshake_timeout_error};
use crate::runtime::session::ResponsesWebSocketConnection;
use crate::runtime::transport_policy::RESPONSES_WEBSOCKET_CONNECT_TIMEOUT;

pub(super) async fn connect(
    mut request: reqwest::Request,
    proxy: Option<&Matcher>,
    error_policy: ErrorPolicyBinding<'_>,
    diagnostics: &RequestDiagnostics,
) -> Result<ResponsesWebSocketConnection> {
    let open = async {
        let destination = request
            .url()
            .as_str()
            .parse::<responses_frames::http::Uri>()
            .map_err(|_| PureError::ConfigError("invalid WebSocket destination".into()))?;
        let scheme = if request.url().scheme() == "https" {
            "wss"
        } else {
            "ws"
        };
        request
            .url_mut()
            .set_scheme(scheme)
            .map_err(|()| PureError::ConfigError("invalid WebSocket scheme".into()))?;
        let mut handshake = Request::new(());
        *handshake.uri_mut() = request
            .url()
            .as_str()
            .parse()
            .map_err(|_| PureError::ConfigError("invalid WebSocket URI".into()))?;
        *handshake.headers_mut() = std::mem::take(request.headers_mut());
        let connector = || {
            HttpsConnectorBuilder::new()
                .with_provider_and_platform_verifier(rustls::crypto::aws_lc_rs::default_provider())
                .map(|builder| builder.https_or_http().enable_http1())
                .map_err(|_| {
                    PureError::ConfigError("cannot load platform certificate verifier".into())
                })
        };
        let result = match proxy.and_then(|matcher| matcher.intercept(&destination)) {
            Some(route) => {
                let mut tunnel = Tunnel::new(route.uri().clone(), connector()?.build());
                if let Some(auth) = route.basic_auth() {
                    tunnel = tunnel.with_auth(auth.clone());
                }
                let stream = connector()?
                    .wrap_connector(tunnel)
                    .call(destination)
                    .await
                    .map_err(|_| {
                        transport_failure(
                            ProviderFailureStage::Handshake,
                            "WebSocket proxy connection failed",
                        )
                    })?;
                upgrade(handshake, TokioIo::new(stream)).await
            }
            None => {
                let stream = connector()?.build().call(destination).await.map_err(|_| {
                    transport_failure(
                        ProviderFailureStage::Handshake,
                        "WebSocket connection failed",
                    )
                })?;
                upgrade(handshake, TokioIo::new(stream)).await
            }
        };
        result.map_err(|error| handshake_error(error, error_policy, diagnostics))
    };
    // The WebSocket library can trace the serialized handshake, including credentials.
    tokio::time::timeout(
        RESPONSES_WEBSOCKET_CONNECT_TIMEOUT,
        Box::pin(open.with_subscriber(tracing::Dispatch::none())),
    )
    .await
    .map_err(handshake_timeout_error)?
}

async fn upgrade<S>(
    handshake: Request,
    stream: S,
) -> std::result::Result<ResponsesWebSocketConnection, responses_frames::Error>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let mut config = responses_frames::protocol::WebSocketConfig::default();
    config.extensions.permessage_deflate = Some(Default::default());
    let (socket, response) =
        codex_socket::client_async_with_config(handshake, stream, Some(config)).await?;
    Ok(ResponsesWebSocketConnection::new(socket).with_headers(response.headers()))
}
