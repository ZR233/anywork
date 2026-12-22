use crate::discovery::ModelCatalogQueryError;
use futures::StreamExt;
use reqwest::{
    Url,
    header::{ETAG, HeaderMap, IF_NONE_MATCH},
};
use std::time::Duration;

use crate::query_transport_error;

const BODY_LIMIT: usize = 4 * 1024 * 1024;

pub enum CatalogResponse {
    Updated {
        bytes: Vec<u8>,
        etag: Option<String>,
    },
    NotModified {
        etag: Option<String>,
    },
}

/// Executes a bounded catalog request using the supplied endpoint and conditional cache token.
pub async fn fetch(
    url: Url,
    headers: HeaderMap,
    previous_etag: Option<&str>,
) -> Result<CatalogResponse, ModelCatalogQueryError> {
    fetch_with_policy(
        url,
        headers,
        previous_etag,
        false,
        #[cfg(test)]
        None,
    )
    .await
}

/// SIWC never passes its subscriber's bearer through a configured proxy.
pub async fn fetch_chatgpt(
    url: Url,
    headers: HeaderMap,
    previous_etag: Option<&str>,
) -> Result<CatalogResponse, ModelCatalogQueryError> {
    fetch_with_policy(
        url,
        headers,
        previous_etag,
        true,
        #[cfg(test)]
        None,
    )
    .await
}

async fn fetch_with_policy(
    url: Url,
    headers: HeaderMap,
    previous_etag: Option<&str>,
    chatgpt: bool,
    #[cfg(test)] fixture_origin: Option<&Url>,
) -> Result<CatalogResponse, ModelCatalogQueryError> {
    let builder = reqwest::Client::builder();
    let client = if chatgpt { builder.no_proxy() } else { builder }
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(query_transport_error)?;
    let mut request = client.get(url).headers(headers);
    if let Some(etag) = previous_etag {
        let mut value = reqwest::header::HeaderValue::from_str(etag)
            .map_err(|_| ModelCatalogQueryError::Configuration)?;
        value.set_sensitive(true);
        request = request.header(IF_NONE_MATCH, value);
    }
    let request = request.build().map_err(query_transport_error)?;
    if chatgpt {
        crate::protocol::chatgpt::validate_catalog_request(&request)
            .map_err(|_| ModelCatalogQueryError::Configuration)?;
    }
    #[cfg(test)]
    let request = {
        let mut request = request;
        if let Some(origin) = fixture_origin {
            // Substitute only the transport destination after validating the real URL.
            let mut target = origin.clone();
            target.set_path(request.url().path());
            target.set_query(request.url().query());
            *request.url_mut() = target;
        }
        request
    };
    let response = client
        .execute(request)
        .await
        .map_err(query_transport_error)?;
    let status = response.status().as_u16();
    let etag = response
        .headers()
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.len() <= 1024)
        .map(str::to_owned);
    if status == 304 {
        return Ok(CatalogResponse::NotModified { etag });
    }
    if !(200..300).contains(&status) {
        return Err(ModelCatalogQueryError::Http { status });
    }
    if response
        .content_length()
        .is_some_and(|len| len > BODY_LIMIT as u64)
    {
        return Err(ModelCatalogQueryError::TooLarge);
    }
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(query_transport_error)?;
        if chunk.len() > BODY_LIMIT - bytes.len() {
            return Err(ModelCatalogQueryError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(CatalogResponse::Updated { bytes, etag })
}

#[cfg(test)]
mod tests {
    use super::{CatalogResponse, fetch_with_policy};
    use crate::discovery::ModelCatalogQueryError;
    use reqwest::{Url, header::HeaderMap};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    const MODELS_URL: &str = "https://api.openai.com/v1/models";

    fn bearer() -> HeaderMap {
        crate::headers(Some("catalog-fixture-token"), None, &Default::default()).unwrap()
    }

    #[tokio::test]
    async fn siwc_catalog_sends_only_bearer_and_conditional_cache_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                assert_ne!(stream.read_line(&mut request).await.unwrap(), 0);
            }
            stream
                .get_mut()
                .write_all(b"HTTP/1.1 304 Not Modified\r\nETag: \"revision\"\r\n\r\n")
                .await
                .unwrap();
            request
        };
        let (response, request) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                fetch_with_policy(
                    Url::parse(MODELS_URL).unwrap(),
                    bearer(),
                    Some("\"revision\""),
                    true,
                    Some(&origin),
                ),
                server,
            )
        })
        .await
        .unwrap();
        assert!(matches!(
            response.unwrap(),
            CatalogResponse::NotModified { etag: Some(etag) } if etag == "\"revision\""
        ));
        let mut lines = request.lines();
        assert_eq!(lines.next(), Some("GET /v1/models HTTP/1.1"));
        let headers: Vec<_> = lines.filter_map(|line| line.split_once(": ")).collect();
        assert_eq!(
            headers
                .iter()
                .filter(|(name, _)| *name == "authorization")
                .collect::<Vec<_>>(),
            [&("authorization", "Bearer catalog-fixture-token")]
        );
        assert!(headers.contains(&("if-none-match", "\"revision\"")));
        assert!(headers.iter().all(|(name, _)| matches!(
            *name,
            "authorization" | "if-none-match" | "host" | "accept" | "accept-encoding"
        )));
    }

    #[tokio::test]
    async fn siwc_catalog_rejects_extra_or_duplicate_wire_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        for name in [
            "AuThOrIzAtIoN",
            "UsEr-AgEnT",
            "user_agent",
            "x-Codex-Future",
            "x-OpenAI-Internal-Future",
            "Originator",
            "client_version",
        ] {
            let mut headers = bearer();
            headers.append(
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                reqwest::header::HeaderValue::from_static("untrusted"),
            );
            let error = tokio::select! {
                result = fetch_with_policy(
                    Url::parse(MODELS_URL).unwrap(),
                    headers,
                    None,
                    true,
                    Some(&origin),
                ) => result,
                _ = listener.accept() => panic!("{name} reached the catalog server"),
            };
            assert!(
                matches!(error, Err(ModelCatalogQueryError::Configuration)),
                "{name} was not rejected as configuration"
            );
        }
    }
}
