//! Read-only account snapshots from the official regional API, never a Chat gateway.

use std::{fmt, time::Duration};

use pl_model_wire::protocol::ProtocolEndpoint;
use pl_model_wire::provider_error::ProviderFailureKind;
use reqwest::{Url, header::CONTENT_TYPE};
use serde::Deserialize;

use crate::{
    endpoint::{AccountKind, ID, Region},
    error::{BaseResponse, business_reason},
};

const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, PartialEq)]
pub enum Usage {
    Balance(Balance),
    Subscription(Vec<ModelRemain>),
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct Balance {
    pub available_amount: String,
    pub cash_balance: String,
    pub voucher_balance: String,
}

impl Balance {
    /// The endpoint has no separate availability flag; this is only the sign of its
    /// reported spendable balance, not a guarantee that a model request is entitled.
    pub fn has_available_funds(&self) -> bool {
        !self.available_amount.starts_with('-')
            && self
                .available_amount
                .bytes()
                .any(|byte| matches!(byte, b'1'..=b'9'))
    }
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct ModelRemain {
    pub model_name: String,
    pub start_time: Option<i64>,
    pub end_time: Option<i64>,
    pub current_interval_total_count: Option<u64>,
    pub current_interval_usage_count: Option<u64>,
    pub current_interval_remaining_percent: Option<f64>,
    pub current_interval_status: Option<u64>,
    pub weekly_start_time: Option<i64>,
    pub weekly_end_time: Option<i64>,
    pub current_weekly_total_count: Option<u64>,
    pub current_weekly_usage_count: Option<u64>,
    pub current_weekly_remaining_percent: Option<f64>,
    pub current_weekly_status: Option<u64>,
    pub weekly_boost_permille: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageError {
    UnsupportedEndpoint,
    MissingCredential,
    InvalidCredential,
    Client,
    Network,
    Http(u16),
    Provider(i64),
    ResponseTooLarge,
    InvalidResponse,
}

impl UsageError {
    /// The official endpoint rejected the selected credential.
    pub fn credential_rejected(self) -> bool {
        match self {
            Self::Http(401 | 403) => true,
            Self::Provider(code) => matches!(
                business_reason(code),
                Some((ProviderFailureKind::Authentication, _))
            ),
            _ => false,
        }
    }

    /// Whether an explicit later refresh might succeed without changing configuration.
    pub fn retryable(self) -> bool {
        match self {
            Self::Network | Self::Http(408 | 429 | 500..=599) => true,
            Self::Provider(code) => business_reason(code).is_some_and(|(_, retryable)| retryable),
            _ => false,
        }
    }
}

impl fmt::Display for UsageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedEndpoint => {
                formatter.write_str("usage requires the matching MiniMax API endpoint")
            }
            Self::MissingCredential => formatter.write_str("MiniMax API key is missing"),
            Self::InvalidCredential => formatter.write_str("invalid MiniMax API key"),
            Self::Client => {
                formatter.write_str("could not initialize the MiniMax usage HTTP client")
            }
            Self::Network => formatter.write_str("MiniMax usage HTTP operation did not complete"),
            Self::Http(status) => write!(formatter, "MiniMax usage returned HTTP {status}"),
            Self::Provider(code) => write!(formatter, "MiniMax usage returned status code {code}"),
            Self::ResponseTooLarge => {
                formatter.write_str("MiniMax usage response exceeds the size limit")
            }
            Self::InvalidResponse => formatter.write_str("invalid MiniMax usage response"),
        }
    }
}

impl std::error::Error for UsageError {}

/// `endpoint` comes from the account's validated configuration and credential lease.
/// Custom headers are deliberately ignored; only the selected account's API key is sent.
pub async fn query_usage(
    endpoint: &ProtocolEndpoint,
    region: Region,
    kind: AccountKind,
) -> Result<Usage, UsageError> {
    if endpoint.protocol != ID || !region.matches_base_url(&endpoint.base_url) {
        return Err(UsageError::UnsupportedEndpoint);
    }
    query_at(endpoint, usage_url(region, kind)?, kind).await
}

fn usage_url(region: Region, kind: AccountKind) -> Result<Url, UsageError> {
    let mut url = Url::parse(region.base_url()).map_err(|_| UsageError::UnsupportedEndpoint)?;
    url.set_path(match kind {
        AccountKind::Api => "/account/query_balance",
        AccountKind::MPlan => "/v1/token_plan/remains",
    });
    Ok(url)
}

async fn query_at(
    endpoint: &ProtocolEndpoint,
    url: Url,
    kind: AccountKind,
) -> Result<Usage, UsageError> {
    let token = endpoint
        .bearer_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or(UsageError::MissingCredential)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|_| UsageError::Client)?;
    let request = client
        .get(url)
        .bearer_auth(token)
        .header(CONTENT_TYPE, "application/json")
        .build()
        .map_err(|_| UsageError::InvalidCredential)?;
    let mut response = client
        .execute(request)
        .await
        .map_err(|_| UsageError::Network)?;
    let status = response.status();
    if !status.is_success() {
        return Err(UsageError::Http(status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
    {
        return Err(UsageError::ResponseTooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UsageError::Network)? {
        if chunk.len() > MAX_RESPONSE_BYTES - bytes.len() {
            return Err(UsageError::ResponseTooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    decode(&bytes, kind)
}

fn decode(bytes: &[u8], kind: AccountKind) -> Result<Usage, UsageError> {
    #[derive(Deserialize)]
    struct Status {
        base_resp: Option<BaseResponse>,
    }
    #[derive(Deserialize)]
    struct Subscription {
        model_remains: Vec<ModelRemain>,
    }

    // Check the envelope first: a business rejection need not carry success fields.
    let status: Status = serde_json::from_slice(bytes).map_err(|_| UsageError::InvalidResponse)?;
    if let Some(base) = status.base_resp
        && base.status_code != 0
    {
        return Err(UsageError::Provider(base.status_code));
    }

    match kind {
        AccountKind::Api => {
            let balance: Balance =
                serde_json::from_slice(bytes).map_err(|_| UsageError::InvalidResponse)?;
            for amount in [
                &balance.available_amount,
                &balance.cash_balance,
                &balance.voucher_balance,
            ] {
                if !is_decimal(amount) {
                    return Err(UsageError::InvalidResponse);
                }
            }
            Ok(Usage::Balance(balance))
        }
        AccountKind::MPlan => {
            let subscription: Subscription =
                serde_json::from_slice(bytes).map_err(|_| UsageError::InvalidResponse)?;
            Ok(Usage::Subscription(subscription.model_remains))
        }
    }
}

fn is_decimal(amount: &str) -> bool {
    let unsigned = amount.strip_prefix(['-', '+']).unwrap_or(amount);
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    match unsigned.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(unsigned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    // Field shapes from MiniMax-AI/cli@918ef99d2a00066f426063c0dbba99f4af52c6fe;
    // synthetic values, including an amount that cannot round-trip through f64.
    const BALANCE: &str = r#"{
        "base_resp":{"status_code":0,"status_msg":"success"},
        "available_amount":"9007199254740993.012345678901",
        "cash_balance":"23.400000",
        "voucher_balance":"0.000000000000001"
    }"#;
    const PLAN: &str = r#"{
        "model_remains":[
            {"model_name":"MiniMax-M*","start_time":1776355200000,"end_time":1776373200000,
             "current_interval_total_count":1500,"current_interval_usage_count":228,
             "current_weekly_total_count":0,"current_weekly_usage_count":0},
            {"model_name":"video","weekly_start_time":1776009600000,"weekly_end_time":1776614400999,
             "current_weekly_remaining_percent":54.5,"current_weekly_status":1,
             "weekly_boost_permille":1500}
        ]
    }"#;

    fn endpoint() -> ProtocolEndpoint {
        let mut endpoint = Region::Global.endpoint();
        endpoint.bearer_token = Some("fixture-key".into());
        endpoint.http_headers = Some(
            [
                ("Authorization".into(), "Bearer must-not-override".into()),
                ("x-api-key".into(), "must-not-forward".into()),
                ("Cookie".into(), "must-not-forward".into()),
            ]
            .into_iter()
            .collect(),
        );
        endpoint
    }

    #[tokio::test]
    async fn only_matching_official_regional_endpoints_are_admitted() {
        for (region, api, plan) in [
            (
                Region::Global,
                "https://api.minimax.io/account/query_balance",
                "https://api.minimax.io/v1/token_plan/remains",
            ),
            (
                Region::China,
                "https://api.minimax.cn/account/query_balance",
                "https://api.minimax.cn/v1/token_plan/remains",
            ),
        ] {
            assert_eq!(usage_url(region, AccountKind::Api).unwrap().as_str(), api);
            assert_eq!(
                usage_url(region, AccountKind::MPlan).unwrap().as_str(),
                plan
            );
            assert_eq!(
                query_usage(&region.endpoint(), region, AccountKind::Api).await,
                Err(UsageError::MissingCredential)
            );
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let loopback = format!("http://{}/v1", listener.local_addr().unwrap());
        for base in [
            loopback.as_str(),
            "https://api.minimax.cn/v1",
            "https://api.minimax.io:9443/v1",
            "https://api.minimax.io@other.invalid/v1",
            "https://api.minimax.io/v1?forward=elsewhere",
            "https://api.minimax.io/v1/another-service",
        ] {
            let mut endpoint = endpoint();
            endpoint.base_url = base.into();
            assert_eq!(
                query_usage(&endpoint, Region::Global, AccountKind::Api).await,
                Err(UsageError::UnsupportedEndpoint),
                "{base}"
            );
        }
        let mut wrong_protocol = endpoint();
        wrong_protocol.protocol = pl_model_wire::protocol::ProtocolId::from_static("openai");
        assert_eq!(
            query_usage(&wrong_protocol, Region::Global, AccountKind::MPlan).await,
            Err(UsageError::UnsupportedEndpoint)
        );
        assert_no_connection(&listener).await;
    }

    #[tokio::test]
    async fn both_services_send_exact_bearer_gets_and_read_typed_snapshots() {
        let result = exchange(AccountKind::Api, "200 OK", BALANCE).await.unwrap();
        let Usage::Balance(balance) = result else {
            panic!("expected balance, got {result:?}");
        };
        assert_eq!(balance.available_amount, "9007199254740993.012345678901");
        assert_eq!(balance.cash_balance, "23.400000");
        assert_eq!(balance.voucher_balance, "0.000000000000001");
        assert!(balance.has_available_funds());

        let result = exchange(AccountKind::MPlan, "200 OK", PLAN).await.unwrap();
        let Usage::Subscription(rows) = result else {
            panic!("expected quota, got {result:?}");
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].current_interval_usage_count, Some(228));
        assert_eq!(rows[0].current_interval_remaining_percent, None);
        assert_eq!(rows[0].current_weekly_total_count, Some(0));
        assert_eq!(rows[1].weekly_end_time, Some(1776614400999));
        assert_eq!(rows[1].current_weekly_remaining_percent, Some(54.5));
        assert_eq!(rows[1].weekly_boost_permille, Some(1500));
    }

    #[tokio::test]
    async fn failures_do_not_become_zero_usage_or_trigger_a_followup_request() {
        for (kind, status, body, expected, retryable) in [
            (
                AccountKind::Api,
                "302 Found",
                "",
                UsageError::Http(302),
                false,
            ),
            (
                AccountKind::Api,
                "401 Unauthorized",
                BALANCE,
                UsageError::Http(401),
                false,
            ),
            (
                AccountKind::Api,
                "403 Forbidden",
                "",
                UsageError::Http(403),
                false,
            ),
            (
                AccountKind::Api,
                "429 Too Many Requests",
                "",
                UsageError::Http(429),
                true,
            ),
            (
                AccountKind::MPlan,
                "503 Service Unavailable",
                "",
                UsageError::Http(503),
                true,
            ),
            (
                AccountKind::Api,
                "200 OK",
                r#"{"base_resp":{"status_code":2049}}"#,
                UsageError::Provider(2049),
                false,
            ),
            (
                AccountKind::MPlan,
                "200 OK",
                r#"{"base_resp":{"status_code":1004}}"#,
                UsageError::Provider(1004),
                false,
            ),
            (
                AccountKind::MPlan,
                "200 OK",
                r#"{"base_resp":{"status_code":1002},"model_remains":[]}"#,
                UsageError::Provider(1002),
                true,
            ),
            (
                AccountKind::Api,
                "200 OK",
                r#"{"available_amount":0,"cash_balance":"0","voucher_balance":"0"}"#,
                UsageError::InvalidResponse,
                false,
            ),
            (
                AccountKind::MPlan,
                "200 OK",
                r#"<html>not quota</html>"#,
                UsageError::InvalidResponse,
                false,
            ),
            (
                AccountKind::MPlan,
                "200 OK",
                r#"{"base_resp":{"status_code":"0"},"model_remains":[]}"#,
                UsageError::InvalidResponse,
                false,
            ),
            (
                AccountKind::MPlan,
                "200 OK",
                r#"{"base_resp":{"status_code":0}}"#,
                UsageError::InvalidResponse,
                false,
            ),
        ] {
            let error = exchange(kind, status, body).await.unwrap_err();
            assert_eq!(error, expected, "{status} / {body}");
            assert_eq!(error.retryable(), retryable, "{error}");
        }
        assert_eq!(
            exchange(AccountKind::MPlan, "200 OK", r#"{"model_remains":[]}"#).await,
            Ok(Usage::Subscription(Vec::new()))
        );
        assert_eq!(
            exchange(
                AccountKind::Api,
                "200 OK",
                &" ".repeat(MAX_RESPONSE_BYTES + 1)
            )
            .await,
            Err(UsageError::ResponseTooLarge)
        );
    }

    async fn exchange(kind: AccountKind, status: &str, body: &str) -> Result<Usage, UsageError> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut url = usage_url(Region::Global, kind).unwrap();
        url.set_scheme("http").unwrap();
        url.set_host(Some("127.0.0.1")).unwrap();
        url.set_port(Some(address.port())).unwrap();
        let endpoint = endpoint();
        let serve = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            let expected = match kind {
                AccountKind::Api => "GET /account/query_balance HTTP/1.1\r\n",
                AccountKind::MPlan => "GET /v1/token_plan/remains HTTP/1.1\r\n",
            };
            assert_eq!(line, expected);
            let mut authorization = Vec::new();
            let mut content_type = None;
            loop {
                line.clear();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    match name.to_ascii_lowercase().as_str() {
                        "authorization" => authorization.push(value.trim().to_owned()),
                        "content-type" => content_type = Some(value.trim().to_owned()),
                        "x-api-key" | "cookie" | "transfer-encoding" => {
                            panic!("unexpected header {name}")
                        }
                        "content-length" => assert_eq!(value.trim(), "0"),
                        _ => {}
                    }
                }
            }
            assert_eq!(authorization, ["Bearer fixture-key"]);
            assert_eq!(content_type.as_deref(), Some("application/json"));
            let response_headers = format!(
                "HTTP/1.1 {status}\r\nLocation: http://{address}/must-not-follow\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket
                .get_mut()
                .write_all(response_headers.as_bytes())
                .await
                .unwrap();
            // For the known oversized case only headers should be needed.
            if body.len() <= MAX_RESPONSE_BYTES {
                socket.get_mut().write_all(body.as_bytes()).await.unwrap();
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(query_at(&endpoint, url, kind), serve)
        })
        .await
        .expect("request did not complete once against loopback");
        assert_no_connection(&listener).await;
        result
    }

    async fn assert_no_connection(listener: &TcpListener) {
        let connected =
            std::future::poll_fn(|cx| std::task::Poll::Ready(listener.poll_accept(cx).is_ready()))
                .await;
        assert!(!connected, "unexpected extra HTTP connection");
    }
}
