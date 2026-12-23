use super::ChatGptAuthError;
use futures::StreamExt;
use std::time::Duration;

fn configured_client(builder: reqwest::ClientBuilder) -> Result<reqwest::Client, ChatGptAuthError> {
    builder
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
    async fn oauth_client_preserves_configured_https_proxy() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let builder = reqwest::Client::builder()
            .proxy(
                reqwest::Proxy::https(format!("http://{}", proxy.local_addr().unwrap())).unwrap(),
            )
            .resolve("auth.openai.com", target.local_addr().unwrap());
        let client = configured_client(builder).unwrap();
        let send = client
            .get("https://auth.openai.com/.well-known/openid-configuration")
            .send();
        let observe = async {
            let (socket, _) = tokio::select! {
                result = proxy.accept() => result.unwrap(),
                _ = target.accept() => panic!("OAuth client ignored the configured proxy"),
            };
            let mut line = String::new();
            BufReader::new(socket).read_line(&mut line).await.unwrap();
            assert_eq!(line, "CONNECT auth.openai.com:443 HTTP/1.1\r\n");
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            let (result, ()) = tokio::join!(send, observe);
            assert!(result.is_err(), "the test proxy closes before TLS");
        })
        .await
        .unwrap();
    }
}
