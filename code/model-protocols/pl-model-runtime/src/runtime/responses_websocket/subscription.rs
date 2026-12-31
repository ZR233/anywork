use pl_model_wire::protocol::chatgpt::{RESOURCE, validate_websocket_request};
use pl_model_wire::provider_error::{
    ErrorObservedAt, ErrorPolicyBinding, ObservedRetry, ProviderErrorContext, request_id,
    transport_failure,
};
use pl_model_wire::transport::{RequestDiagnostics, read_response_error, response_failure};
use pl_protocol::{ProviderFailureStage, ProviderRecovery, PureError, Result};
use reqwest::header::{
    CONNECTION, HOST, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use reqwest::{Client, Request, StatusCode, Version};
use tokio::time::{Instant, timeout_at};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::{client::generate_key, derive_accept_key};
use tokio_tungstenite::tungstenite::protocol::Role;

use super::error::{classify_upgrade_rejection, handshake_timeout_error, protocol_failure};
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

pub(super) async fn connect(
    client: &Client,
    request: Request,
    error_policy: ErrorPolicyBinding<'_>,
    diagnostics: &RequestDiagnostics,
) -> Result<ResponsesWebSocketConnection> {
    let accept = derive_accept_key(request.headers()[SEC_WEBSOCKET_KEY].as_bytes());
    let deadline = Instant::now() + RESPONSES_WEBSOCKET_CONNECT_TIMEOUT;
    let response = timeout_at(deadline, client.execute(request))
        .await
        .map_err(handshake_timeout_error)?
        .map_err(upgrade_error)?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(rejected_upgrade(response, error_policy, diagnostics, deadline).await);
    }

    if !valid_upgrade(&response, &accept) {
        // Do not proceed on an invalid upgrade; a fresh HTTPS inference
        // request through the same proxy policy is safe (no frame was sent).
        let mut failure = protocol_failure(
            ProviderFailureStage::Handshake,
            "invalid ChatGPT Responses WebSocket upgrade",
        );
        failure.context.recovery = ProviderRecovery::HttpFallback;
        failure.http_status = Some(response.status().as_u16());
        failure.context.request_id =
            request_id(response.headers()).and_then(|value| diagnostics.safe_identifier(value));
        return Err(failure.into());
    }
    let upgraded = timeout_at(deadline, response.upgrade())
        .await
        .map_err(handshake_timeout_error)?
        .map_err(upgrade_error)?;
    let socket = WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await;
    Ok(ResponsesWebSocketConnection::new(socket))
}

async fn rejected_upgrade(
    response: reqwest::Response,
    error_policy: ErrorPolicyBinding<'_>,
    diagnostics: &RequestDiagnostics,
    deadline: Instant,
) -> PureError {
    let observed_at = ErrorObservedAt::now();
    let status = response.status();
    let server_request_id = request_id(response.headers()).map(str::to_owned);
    let retry = ObservedRetry::from_headers(response.headers(), observed_at);
    let result = timeout_at(
        deadline,
        read_response_error(
            response,
            Some(error_policy),
            ProviderFailureStage::Handshake,
            Some(diagnostics),
            observed_at,
        ),
    )
    .await;
    let mut failure = match result {
        Ok(result) => classify_upgrade_rejection(result.failure, retry),
        Err(source) => {
            // A stalled denial must not become a connection error eligible
            // for downgrade. Retain the received status and safe headers.
            let redact = |text: &str| diagnostics.redact_text(text);
            let context = ProviderErrorContext {
                stage: ProviderFailureStage::Handshake,
                request_id: server_request_id.as_deref(),
                http_status: Some(status.as_u16()),
                observed_at,
                header_retry: retry,
                redact: &redact,
            };
            return response_failure(Some(error_policy), &[], &context)
                .with_source(source)
                .into();
        }
    };
    if status.is_success() && failure.kind == pl_protocol::ProviderFailureKind::Protocol {
        failure.message =
            format!("ChatGPT Responses WebSocket upgrade was not accepted (HTTP {status})");
        failure.context.recovery = ProviderRecovery::HttpFallback;
    }
    failure.into()
}

fn valid_upgrade(response: &reqwest::Response, accept: &str) -> bool {
    let headers = response.headers();
    let unique = |name| {
        let mut values = headers.get_all(name).iter();
        let value = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(value)
    };
    response.version() == Version::HTTP_11
        && headers.get_all(CONNECTION).iter().any(|value| {
            value.to_str().is_ok_and(|value| {
                value
                    .split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
            })
        })
        && unique(UPGRADE).is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
        && unique(SEC_WEBSOCKET_ACCEPT) == Some(accept)
        && !headers.contains_key(SEC_WEBSOCKET_PROTOCOL)
        && !headers.contains_key(SEC_WEBSOCKET_EXTENSIONS)
}

fn upgrade_error(source: reqwest::Error) -> PureError {
    let failure = if source.is_builder() || source.is_redirect() {
        protocol_failure(
            ProviderFailureStage::Handshake,
            "invalid ChatGPT Responses WebSocket handshake request",
        )
    } else {
        transport_failure(
            ProviderFailureStage::Handshake,
            "ChatGPT Responses WebSocket handshake failed",
        )
    };
    failure.with_source(source.without_url()).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::http::Response;

    #[test]
    fn upgrade_requires_one_matching_accept_and_no_unsolicited_negotiation() {
        let key = generate_key();
        let accept = derive_accept_key(key.as_bytes());
        let handshake = || {
            Response::builder()
                .status(StatusCode::SWITCHING_PROTOCOLS)
                .version(Version::HTTP_11)
                .header(CONNECTION, "keep-alive, UpGrAdE")
                .header(UPGRADE, "WebSocket")
                .header(SEC_WEBSOCKET_ACCEPT, &accept)
        };
        assert!(valid_upgrade(
            &handshake().body("").unwrap().into(),
            &accept
        ));
        for (header, value) in [
            (SEC_WEBSOCKET_EXTENSIONS, "permessage-deflate"),
            (SEC_WEBSOCKET_PROTOCOL, "responses"),
            (SEC_WEBSOCKET_ACCEPT, accept.as_str()),
        ] {
            let response = handshake().header(header, value).body("").unwrap().into();
            assert!(!valid_upgrade(&response, &accept));
        }
    }
}
