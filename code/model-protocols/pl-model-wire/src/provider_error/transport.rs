use std::{error::Error, fmt::Write, io::ErrorKind};

use pl_protocol::{
    ProviderFailure, ProviderFailureKind as Kind, ProviderFailureStage, PureError, RetryDisposition,
};

use super::{redact_secret_like_values, transport_failure};

/// Identifies local deadline expiry before response headers or during stream reads,
/// without treating provider HTTP status codes or ordinary disconnects as timeouts.
pub fn is_timeout_failure(failure: &ProviderFailure) -> bool {
    failure.kind == Kind::Transport
        && matches!(
            failure.context.stage,
            ProviderFailureStage::Request | ProviderFailureStage::Stream
        )
        && failure.http_status.is_none()
        && failure.sources().any(|source| {
            source.is::<tokio::time::error::Elapsed>()
                || source
                    .downcast_ref::<reqwest::Error>()
                    .is_some_and(reqwest::Error::is_timeout)
        })
}

pub fn reqwest_error_to_pure(error: reqwest::Error) -> PureError {
    let error = error.without_url();
    let detail = reqwest_error_detail(&error);
    let mut failure =
        if error.is_timeout() || error.is_connect() || detail.request_transport_interruption {
            transport_failure(ProviderFailureStage::Request, detail.message)
        } else {
            let kind = if error.is_builder() || error.is_redirect() {
                Kind::InvalidRequest
            } else if error.is_decode() || error.is_body() {
                // This boundary also handles Response::json(). Raw body reads use
                // reqwest_body_error_to_pure before any model decoding.
                Kind::Protocol
            } else {
                Kind::Unknown
            };
            let mut failure =
                ProviderFailure::new(kind, detail.message, RetryDisposition::Permanent);
            failure.context.stage = ProviderFailureStage::Request;
            failure
        };
    failure.http_status = error.status().map(|status| status.as_u16());
    failure.with_source(error).into()
}

pub fn reqwest_body_error_to_pure(error: reqwest::Error) -> PureError {
    // At bytes_stream(), Decode describes HTTP body framing or decoding.
    let error = error.without_url();
    let detail = format!(
        "response body read failed: {}",
        reqwest_error_detail(&error).message
    );
    let mut failure = transport_failure(ProviderFailureStage::Stream, detail);
    failure.http_status = error.status().map(|status| status.as_u16());
    failure.with_source(error).into()
}

struct ReqwestErrorDetail {
    message: String,
    request_transport_interruption: bool,
}

fn reqwest_error_detail(error: &reqwest::Error) -> ReqwestErrorDetail {
    let mut message = redact_secret_like_values(&error.to_string());
    let mut request_transport_interruption = false;
    let classify_response_start = !(error.is_builder() || error.is_redirect() || error.is_status());
    if error.is_timeout() {
        message.push_str("; timeout=true");
        if error.is_connect() {
            message.push_str("; connect=true");
        }
    }
    let mut source = error.source();
    for _ in 0..8 {
        let Some(cause) = source else { break };
        // Hyper's Display is a fixed category. Arbitrary sources can contain
        // request URLs, credentials or provider content.
        if let Some(error) = cause.downcast_ref::<hyper::Error>() {
            let _ = write!(message, "; hyper={error}");
            request_transport_interruption |=
                classify_response_start && (error.is_incomplete_message() || error.is_closed());
        } else if let Some(h2_error) = cause.downcast_ref::<h2::Error>() {
            append_h2_diagnostic(&mut message, h2_error);
            request_transport_interruption |=
                error.is_request() && is_retryable_remote_h2_interruption(h2_error);
        } else if let Some(error) = cause.downcast_ref::<std::io::Error>() {
            let _ = write!(message, "; io={:?}", error.kind());
            request_transport_interruption |= classify_response_start
                && matches!(
                    error.kind(),
                    ErrorKind::ConnectionAborted
                        | ErrorKind::ConnectionReset
                        | ErrorKind::BrokenPipe
                        | ErrorKind::UnexpectedEof
                        | ErrorKind::TimedOut
                );
            if let Some(code) = error.raw_os_error() {
                let _ = write!(message, "; os_code={code}");
            }
        }
        source = cause.source();
    }
    ReqwestErrorDetail {
        message,
        request_transport_interruption,
    }
}

fn append_h2_diagnostic(message: &mut String, error: &h2::Error) {
    // h2::Error's Display includes GOAWAY debug data; emit only safe event and reason fields.
    let event = match (error.is_remote(), error.is_reset(), error.is_go_away()) {
        (true, true, _) => "remote_rst_stream",
        (true, false, true) => "remote_goaway",
        (false, true, _) => "local_rst_stream",
        (false, false, true) => "local_goaway",
        _ if error.is_io() => "io",
        _ => "other",
    };
    let _ = write!(message, "; h2={event}");
    if let Some(reason) = error.reason() {
        let _ = write!(
            message,
            "; reason={reason:?}; reason_code={}",
            u32::from(reason)
        );
    }
}

fn is_retryable_remote_h2_interruption(error: &h2::Error) -> bool {
    error.is_remote()
        && error.reason().is_some_and(|reason| {
            matches!(
                reason,
                h2::Reason::NO_ERROR
                    | h2::Reason::REFUSED_STREAM
                    | h2::Reason::CANCEL
                    | h2::Reason::INTERNAL_ERROR
                    | h2::Reason::STREAM_CLOSED
                    | h2::Reason::SETTINGS_TIMEOUT
                    | h2::Reason::CONNECT_ERROR
            )
        })
}
