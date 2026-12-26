use std::io;

use anyhow::{Context, Result, ensure};
use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use futures::{StreamExt, stream};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

/// An HTTP response compiled from a fault scenario. Body chunks are opaque.
#[derive(Debug, Clone)]
pub struct RawHttpReply {
    status: StatusCode,
    headers: HeaderMap,
    chunks: Vec<Bytes>,
    end: BodyEnd,
}

impl RawHttpReply {
    pub(crate) fn into_response(self, stopping: CancellationToken) -> Response {
        let chunks = stream::iter(self.chunks.into_iter().map(Ok));
        let end = stream::once(async move {
            match self.end {
                BodyEnd::Complete => None,
                BodyEnd::Disconnect => {
                    // Yield once so the HTTP driver can flush preceding data frames
                    // before a body error aborts the transfer.
                    tokio::task::yield_now().await;
                    Some(Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "fixture response body disconnected",
                    )))
                }
                BodyEnd::Hang => {
                    stopping.cancelled().await;
                    None
                }
            }
        })
        .filter_map(std::future::ready);
        let mut response = Response::new(Body::from_stream(chunks.chain(end)));
        *response.status_mut() = self.status;
        *response.headers_mut() = self.headers;
        response
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HttpReplySpec {
    status: u16,
    #[serde(default)]
    headers: Vec<HeaderSpec>,
    #[serde(default)]
    chunks: Vec<ChunkSpec>,
    #[serde(default)]
    end: BodyEnd,
}

impl HttpReplySpec {
    pub(super) fn compile(self) -> Result<RawHttpReply> {
        let status = StatusCode::from_u16(self.status)?;
        ensure!(
            (200..=599).contains(&self.status),
            "HTTP reply must have a final status in 200..=599"
        );
        let headers = compile_headers(self.headers)?;
        let chunks = self
            .chunks
            .into_iter()
            .map(ChunkSpec::compile)
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            !matches!(
                status,
                StatusCode::NO_CONTENT | StatusCode::RESET_CONTENT | StatusCode::NOT_MODIFIED
            ) || (chunks.iter().all(Bytes::is_empty) && self.end == BodyEnd::Complete),
            "a bodyless HTTP status cannot send or interrupt a response body"
        );
        Ok(RawHttpReply {
            status,
            headers,
            chunks,
            end: self.end,
        })
    }
}

fn compile_headers(spec: Vec<HeaderSpec>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for HeaderSpec { name, value } in spec {
        let name = header::HeaderName::from_bytes(name.as_bytes())
            .context("invalid response header name")?;
        ensure!(
            !matches!(name, header::CONTENT_LENGTH | header::TRANSFER_ENCODING),
            "HTTP framing headers are controlled by the fixture"
        );
        let value =
            header::HeaderValue::from_str(&value).context("invalid response header value")?;
        headers
            .try_append(name, value)
            .context("too many response headers")?;
    }
    Ok(headers)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HeaderSpec {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChunkSpec {
    Text(String),
    Hex(String),
}

impl ChunkSpec {
    fn compile(self) -> Result<Bytes> {
        match self {
            Self::Text(text) => Ok(Bytes::from(text)),
            Self::Hex(hex) => Ok(Bytes::from(
                hex::decode(hex).context("invalid response chunk hex")?,
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BodyEnd {
    #[default]
    Complete,
    Disconnect,
    Hang,
}
