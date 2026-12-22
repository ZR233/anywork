use super::ChatGptAuthError;
use futures::StreamExt;
use std::time::Duration;

fn configured_client(builder: reqwest::ClientBuilder) -> Result<reqwest::Client, ChatGptAuthError> {
    builder
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| ChatGptAuthError::RequestNotSent)
}

/// The oauth2/openidconnect adapter contract accepts an async closure over HTTP values.
/// No second HTTP/TLS stack, redirects, retries, body diagnostics or detached tasks.
pub(super) async fn request(
    input: oauth2::HttpRequest,
) -> Result<oauth2::HttpResponse, ChatGptAuthError> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let uri = url::Url::parse(&input.uri().to_string())
            .map_err(|_| ChatGptAuthError::InvalidIdentity)?;
        if uri.scheme() != "https"
            || uri.host_str() != Some("auth.openai.com")
            || uri.port_or_known_default() != Some(443)
            || !uri.username().is_empty()
            || uri.password().is_some()
            || uri.fragment().is_some()
        {
            return Err(ChatGptAuthError::InvalidIdentity);
        }
        let client = configured_client(reqwest::Client::builder())?;
        let (parts, body) = input.into_parts();
        let response = client
            .request(parts.method, parts.uri.to_string())
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(|_| ChatGptAuthError::Network)?;
        if response
            .content_length()
            .is_some_and(|size| size > 1_048_576)
        {
            return Err(ChatGptAuthError::Network);
        }
        let mut output = oauth2::http::Response::builder().status(response.status());
        *output.headers_mut().ok_or(ChatGptAuthError::Network)? = response.headers().clone();
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| ChatGptAuthError::Network)?;
            if bytes.len() + chunk.len() > 1_048_576 {
                return Err(ChatGptAuthError::Network);
            }
            bytes.extend_from_slice(&chunk);
        }
        output.body(bytes).map_err(|_| ChatGptAuthError::Network)
    })
    .await
    .map_err(|_| ChatGptAuthError::Network)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn oauth_client_connects_directly_even_if_a_proxy_was_configured() {
        let proxy = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        proxy.set_nonblocking(true).unwrap();
        let target = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
        let builder = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(proxy_url).unwrap())
            .resolve("auth.openai.com", target.local_addr().unwrap());
        let client = configured_client(builder).unwrap();
        let send = tokio::spawn(async move {
            client
                .get("https://auth.openai.com/.well-known/openid-configuration")
                .send()
                .await
        });
        // The target receives a TLS connection; it is deliberately not a TLS server.
        let (socket, _) = tokio::time::timeout(Duration::from_secs(5), target.accept())
            .await
            .expect("OAuth client did not connect directly")
            .unwrap();
        drop(socket);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), send)
                .await
                .expect("OAuth request did not terminate")
                .unwrap()
                .is_err()
        );
        assert_eq!(
            proxy.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "the OAuth request must not reach the proxy"
        );
    }
}
