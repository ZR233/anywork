use pl_model_openai_wire::error::{OpenAiError, decode_openai_error};
use pl_model_wire::protocol::chatgpt::SubscriptionPause;
use pl_model_wire::provider_error::{
    ClassifiedProviderError, ErrorDecodeError, ProviderErrorEntry, ProviderErrorInput,
    ProviderErrorPolicy, ProviderFailureKind as Kind, ProviderRecovery,
};
use serde_json::Value;

#[derive(Debug)]
pub(crate) struct OpenAiErrorPolicy;

#[derive(Debug)]
pub(crate) struct CompatibleErrorPolicy;

impl ProviderErrorPolicy for OpenAiErrorPolicy {
    fn decode_error(
        &self,
        input: ProviderErrorInput<'_>,
    ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
        let http_bad_gateway = is_http_bad_gateway(&input);
        let subscription = input
            .endpoint
            .and_then(|endpoint| endpoint.chatgpt_subscription());

        if let Some(error) = decode_openai_error(&input)? {
            let status = input.failure_status(error.http_status);
            if let Some(subscription) = subscription
                && let Some(rule) = error.code.as_deref().and_then(chatgpt_error_rule)
            {
                if matches!(
                    error.code.as_deref(),
                    Some(
                        "subscription_sharing_invalid_user"
                            | "chatpass_v2_scope_not_authorized"
                            | "chatpass_v2_invalid_authorization_context"
                    )
                ) {
                    subscription.invalidate_catalog();
                }
                let mut classified = error.classify(
                    rule.kind,
                    rule.retryable && !matches!(status, Some(401 | 403)),
                );
                if input.entry == ProviderErrorEntry::HttpResponse
                    && let Some(status) = input.http_status
                {
                    classified.http_status = Some(status);
                }
                if rule.kind == Kind::Quota {
                    subscription.pause_usage(SubscriptionPause::UsageLimit);
                    classified.message.push_str("; Manage usage: ");
                    classified
                        .message
                        .push_str(pl_model_wire::protocol::chatgpt::MANAGE_USAGE_URL);
                } else if classified.code.as_deref()
                    == Some("subscription_sharing_user_not_eligible")
                {
                    subscription.pause_usage(SubscriptionPause::Ineligible);
                }
                return Ok(Some(classified));
            }
            let code = error.code.as_deref();
            let recovery = match (code, error.param.as_deref(), input.entry, status) {
                (Some("file_not_found" | "file_expired"), _, _, _) => {
                    ProviderRecovery::RefreshAttachments
                }
                (
                    Some(
                        "previous_response_not_found"
                        | "previous_response_id_not_found"
                        | "invalid_previous_response_id",
                    ),
                    _,
                    ProviderErrorEntry::WebSocket,
                    _,
                )
                | (
                    Some("not_found" | "invalid_request_error"),
                    Some("previous_response_id"),
                    ProviderErrorEntry::WebSocket,
                    None | Some(400 | 404),
                ) => ProviderRecovery::FullContext,
                _ => ProviderRecovery::None,
            };
            let resets_at = error.resets_at;
            let resets_in_seconds = error.resets_in_seconds;
            let fallback = official_http_fallback(status, http_bad_gateway);
            let mut classified = ClassifiedProviderError::from(OfficialError {
                error,
                fallback,
                status,
            });
            if subscription.is_some()
                && classified.kind == Kind::Quota
                && is_usage_limit_reached(&classified)
            {
                attach_usage_limit_reset(&mut classified, resets_at, resets_in_seconds);
            }
            classified.recovery = if subscription.is_some()
                && recovery == ProviderRecovery::FullContext
                && (!matches!(status, None | Some(400 | 404))
                    || classified.kind != Kind::InvalidRequest
                    || input
                        .payload
                        .and_then(|value| value.get("type"))
                        .and_then(Value::as_str)
                        != Some("error"))
            {
                ProviderRecovery::None
            } else {
                recovery
            };
            return Ok(Some(classified));
        }
        if subscription.is_some()
            && input.entry == ProviderErrorEntry::HttpResponse
            && matches!(input.http_status, Some(401 | 403 | 503))
            && let Some(detail) = input
                .payload
                .and_then(|value| value.get("detail"))
                .and_then(Value::as_str)
        {
            let mut classified = official_http_fallback(input.http_status, http_bad_gateway);
            // ProviderErrorContext owns final credential redaction.
            classified.message = detail.to_owned();
            return Ok(Some(classified));
        }
        Ok(input
            .http_status
            .filter(|status| *status >= 400)
            .map(|status| official_http_fallback(Some(status), http_bad_gateway)))
    }
}

struct OfficialError {
    error: OpenAiError,
    fallback: ClassifiedProviderError,
    status: Option<u16>,
}

impl From<OfficialError> for ClassifiedProviderError {
    fn from(
        OfficialError {
            error,
            fallback,
            status,
        }: OfficialError,
    ) -> Self {
        let code = error.code.as_deref();
        let error_type = error.error_type.as_deref();
        // A specific permanent subtype wins over the generic rate-limit and server categories.
        let permanent = [code, error_type]
            .into_iter()
            .flatten()
            .find_map(|value| match value {
                "insufficient_quota"
                | "usage_limit_reached"
                | "credit_balance_exhausted"
                | "billing_hard_limit_reached"
                | "billing_not_active" => Some(Kind::Quota),
                "invalid_api_key" | "authentication_error" | "invalid_authentication" => {
                    Some(Kind::Authentication)
                }
                "permission_denied" | "insufficient_permissions" => Some(Kind::Authorization),
                "context_length_exceeded" | "context_window_exceeded" => Some(Kind::ContextLimit),
                "content_filter" | "content_policy_violation" => Some(Kind::ContentBlocked),
                "max_output_tokens" => Some(Kind::OutputLimit),
                "model_not_found"
                | "unsupported_model"
                | "file_not_found"
                | "file_expired"
                | "previous_response_not_found"
                | "previous_response_id_not_found"
                | "invalid_previous_response_id" => Some(Kind::InvalidRequest),
                _ => None,
            });
        let (kind, retryable) = if let Some(kind) = error.terminal_kind.or(permanent) {
            (kind, false)
        } else if code == Some("websocket_connection_limit_reached")
            && matches!(status, Some(401 | 402 | 403 | 407 | 429))
        {
            // Credential/access/quota facts take priority over connection age,
            // for both subscription and API-key accounts.
            let kind = if status == Some(429) {
                Kind::RateLimit
            } else {
                fallback.kind
            };
            (kind, fallback.retryable)
        } else if code == Some("websocket_connection_limit_reached") {
            // This is the documented connection lifetime limit, not provider overload.
            (Kind::Transport, true)
        } else if matches!(
            fallback.kind,
            Kind::Authentication | Kind::Authorization | Kind::InvalidRequest
        ) {
            (fallback.kind, false)
        } else if code == Some("invalid_request_error")
            || error_type == Some("invalid_request_error")
        {
            (Kind::InvalidRequest, false)
        } else if is_route_rate_limit(status, &error) {
            (Kind::RateLimit, true)
        } else {
            [code, error_type]
                .into_iter()
                .flatten()
                .find_map(|reason| match reason {
                    "rate_limit_exceeded" => Some((Kind::RateLimit, true)),
                    "server_error"
                    | "server_is_overloaded"
                    | "slow_down"
                    | "upstream_error"
                    | "temporarily_unavailable"
                    | "service_unavailable" => Some((Kind::ServiceBusy, true)),
                    "request_timeout" => Some((Kind::Transport, true)),
                    _ => None,
                })
                .unwrap_or((fallback.kind, fallback.retryable))
        };
        error.classify(kind, retryable)
    }
}

fn is_route_rate_limit(status: Option<u16>, error: &OpenAiError) -> bool {
    status == Some(429)
        && [error.code.as_deref(), error.error_type.as_deref()]
            .contains(&Some("route_rate_limit_exceeded"))
}

fn is_usage_limit_reached(classified: &ClassifiedProviderError) -> bool {
    [classified.code.as_deref(), classified.error_type.as_deref()]
        .contains(&Some("usage_limit_reached"))
}

fn attach_usage_limit_reset(
    classified: &mut ClassifiedProviderError,
    resets_at: Option<i64>,
    resets_in_seconds: Option<u64>,
) {
    if resets_at.is_none() && resets_in_seconds.is_none() {
        return;
    }
    let mut map = match classified.details.take().map(|details| *details) {
        Some(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    if let Some(secs) = resets_at {
        map.insert("resetsAt".into(), Value::from(secs));
    }
    if let Some(secs) = resets_in_seconds {
        map.insert("resetsInSeconds".into(), Value::from(secs));
    }
    classified.details = Some(Box::new(Value::Object(map)));
}

fn official_http_fallback(status: Option<u16>, http_bad_gateway: bool) -> ClassifiedProviderError {
    let mut result = openai_http_fallback(status, http_bad_gateway);
    if status == Some(408) {
        result.kind = Kind::Transport;
        result.retryable = true;
    }
    result
}

fn is_http_bad_gateway(input: &ProviderErrorInput<'_>) -> bool {
    input.entry == ProviderErrorEntry::HttpResponse && input.http_status == Some(502)
}

fn openai_http_fallback(status: Option<u16>, http_bad_gateway: bool) -> ClassifiedProviderError {
    let mut result = ClassifiedProviderError::from_http_status(status);
    if http_bad_gateway {
        result.kind = Kind::ServiceBusy;
        result.retryable = true;
    }
    result
}

struct ChatGptErrorRule {
    kind: Kind,
    retryable: bool,
}

fn chatgpt_error_rule(code: &str) -> Option<ChatGptErrorRule> {
    let kind = match code {
        "subscription_sharing_usage_limit_exceeded"
        | "subscription_sharing_workplace_individual_usage_limit_exceeded" => Kind::Quota,
        "subscription_sharing_user_not_eligible"
        | "chatpass_v2_scope_not_authorized"
        | "chatpass_v2_invalid_authorization_context" => Kind::Authorization,
        "subscription_sharing_route_not_supported"
        | "subscription_sharing_unsupported_capability" => Kind::InvalidRequest,
        "subscription_sharing_invalid_user" => Kind::Authentication,
        "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => {
            Kind::ServiceBusy
        }
        _ => return None,
    };
    Some(ChatGptErrorRule {
        kind,
        retryable: kind == Kind::ServiceBusy,
    })
}

impl ProviderErrorPolicy for CompatibleErrorPolicy {
    fn decode_error(
        &self,
        input: ProviderErrorInput<'_>,
    ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
        let http_bad_gateway = is_http_bad_gateway(&input);
        let Some(error) = decode_openai_error(&input)? else {
            return Ok(
                http_bad_gateway.then(|| openai_http_fallback(input.http_status, http_bad_gateway))
            );
        };
        let status = input.failure_status(error.http_status);
        let fallback = openai_http_fallback(status, http_bad_gateway);
        let code = error.code.as_deref();
        let error_type = error.error_type.as_deref();
        let (kind, retryable) = if let Some(kind) = error.terminal_kind {
            (kind, false)
        } else if matches!(
            fallback.kind,
            Kind::Authentication | Kind::Authorization | Kind::InvalidRequest
        ) {
            (fallback.kind, false)
        } else if error_type == Some("invalid_request_error")
            || code == Some("invalid_request_error")
        {
            (Kind::InvalidRequest, false)
        } else if is_route_rate_limit(status, &error) {
            (Kind::RateLimit, true)
        } else if code == Some("upstream_error") {
            (Kind::ServiceBusy, true)
        } else {
            (fallback.kind, fallback.retryable)
        };
        Ok(Some(error.classify(kind, retryable)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_model_wire::completion::stream::event::ModelStreamEvent;
    use pl_model_wire::protocol::WireApi;
    use pl_model_wire::provider_error::{
        ErrorObservedAt, ErrorPolicyBinding, ObservedRetry, ProviderErrorContext,
        StreamFrameContext,
    };
    use pl_model_wire::transport::{RequestDiagnostics, response_failure};
    use pl_protocol::{ProviderFailureStage, RetryDisposition};
    use reqwest::header::{HeaderMap, HeaderValue};
    use serde_json::{Value, json};
    use std::time::Duration;

    fn subscription_endpoint() -> pl_model_wire::protocol::ProtocolEndpoint {
        use pl_model_wire::protocol::chatgpt::{ChatGptSubscription, RESOURCE};
        let mut endpoint = crate::endpoint::endpoint(Some(RESOURCE.into()));
        let availability = pl_model_wire::protocol::chatgpt::ChatGptAvailability::default();
        availability
            .publish_catalog(
                "test-registration".into(),
                "test-generation".into(),
                [("test-model".to_owned(), false)].into(),
            )
            .unwrap();
        endpoint.service_capabilities.chatgpt_subscription = Some(ChatGptSubscription::new(
            "test-registration".into(),
            "test-generation".into(),
            availability,
            false,
        ));
        endpoint
    }

    #[test]
    fn siwc_codes_classify_identically_in_http_and_responses_sse() {
        let policy = crate::adapter::ADAPTER.error_policy;
        for (code, status, kind) in [
            (
                "subscription_sharing_usage_limit_exceeded",
                429,
                Kind::Quota,
            ),
            (
                "subscription_sharing_workplace_individual_usage_limit_exceeded",
                429,
                Kind::Quota,
            ),
            (
                "subscription_sharing_user_not_eligible",
                403,
                Kind::Authorization,
            ),
            (
                "subscription_sharing_unsupported_capability",
                400,
                Kind::InvalidRequest,
            ),
            (
                "subscription_sharing_route_not_supported",
                403,
                Kind::InvalidRequest,
            ),
            ("chatpass_v2_scope_not_authorized", 403, Kind::Authorization),
            (
                "chatpass_v2_invalid_authorization_context",
                403,
                Kind::Authorization,
            ),
            (
                "subscription_sharing_invalid_user",
                401,
                Kind::Authentication,
            ),
            (
                "subscription_sharing_usage_unavailable",
                503,
                Kind::ServiceBusy,
            ),
            (
                "subscription_sharing_user_unavailable",
                503,
                Kind::ServiceBusy,
            ),
        ] {
            let endpoint = subscription_endpoint();
            let binding = Some(ErrorPolicyBinding {
                policy,
                wire_api: WireApi::Responses,
                endpoint: Some(&endpoint),
            });
            let context = |stage, http_status| ProviderErrorContext {
                stage,
                request_id: Some("req-siwc"),
                http_status,
                observed_at: ErrorObservedAt::now(),
                header_retry: ObservedRetry::Absent,
                redact: &str::to_owned,
            };
            let error = json!({"code":code,"message":"provider reason","param":"tools"});
            for actual_http_status in [status, 409, 200, 403] {
                let mut payload_error = error.clone();
                payload_error["status_code"] = json!(418);
                let failure = response_failure(
                    binding,
                    json!({"error":payload_error}).to_string().as_bytes(),
                    &context(ProviderFailureStage::Request, Some(actual_http_status)),
                );
                assert_eq!(failure.kind, kind, "{code}");
                assert_eq!(failure.http_status, Some(actual_http_status), "{code}");
                assert_eq!(failure.context.request_id.as_deref(), Some("req-siwc"));
                assert_eq!(
                    failure.retry.is_retryable(),
                    kind == Kind::ServiceBusy && !matches!(actual_http_status, 401 | 403)
                );
            }
            let mut decoder = pl_model_openai_wire::codec::OPENAI_WIRE_CODEC
                .new_stream_decoder(WireApi::Responses, &Default::default());
            let frame = decoder
                .decode_frame(
                    &json!({"type":"response.failed","response":{"status":"failed","error":error,"usage":{"input_tokens":5}}}).to_string(),
                    &StreamFrameContext {
                        policy,
                        entry: ProviderErrorEntry::Sse,
                        event_name: None,
                        wire_api: WireApi::Responses,
                        endpoint: Some(&endpoint),
                        failure: context(ProviderFailureStage::Stream, None),
                    },
                )
                .unwrap();
            assert!(frame.reached_terminal);
            assert!(matches!(
                frame.events.first(),
                Some(ModelStreamEvent::Usage { usage, terminal: true }) if usage.input_tokens == Some(5)
            ));
            let Some(ModelStreamEvent::Failed { failure: streamed }) = frame.events.last() else {
                panic!("response.failed must produce a failure");
            };
            assert_eq!(streamed.kind, kind, "{code}");
            assert_eq!(streamed.code.as_deref(), Some(code));
            assert_eq!(streamed.http_status, None);
            assert_eq!(streamed.context.request_id.as_deref(), Some("req-siwc"));
            assert_eq!(streamed.details.as_deref().unwrap()["param"], "tools");
            assert_eq!(streamed.retry.is_retryable(), kind == Kind::ServiceBusy);
            let subscription = endpoint.chatgpt_subscription().unwrap();
            assert_eq!(
                subscription.validate_model("test-model", false).is_err(),
                kind == Kind::Quota
                    || matches!(
                        code,
                        "subscription_sharing_user_not_eligible"
                            | "subscription_sharing_invalid_user"
                            | "chatpass_v2_scope_not_authorized"
                            | "chatpass_v2_invalid_authorization_context"
                    )
            );
            if code == "subscription_sharing_user_not_eligible" {
                assert!(subscription.has_published_catalog());
                subscription.retry_usage().unwrap();
                subscription.validate_model("test-model", false).unwrap();
            }
            if kind == Kind::Quota {
                assert!(streamed.message.contains("provider reason"));
                assert!(
                    streamed
                        .message
                        .contains("https://chatgpt.com/settings/usage")
                );
                subscription.retry_usage().unwrap();
                subscription.validate_model("test-model", false).unwrap();
            }
        }
    }

    #[test]
    fn siwc_direct_admission_preserves_status_and_redacts_details() {
        let endpoint = subscription_endpoint();
        for (status, kind, retryable) in [
            (401, Kind::Authentication, false),
            (403, Kind::Authorization, false),
            (429, Kind::Unknown, true),
            (503, Kind::ServiceBusy, true),
        ] {
            let failure = response_failure(
                Some(ErrorPolicyBinding {
                    policy: crate::adapter::ADAPTER.error_policy,
                    wire_api: WireApi::Responses,
                    endpoint: Some(&endpoint),
                }),
                br#"{"detail":"denied for synthetic-secret"}"#,
                &ProviderErrorContext {
                    stage: ProviderFailureStage::Request,
                    request_id: Some("req-admission"),
                    http_status: Some(status),
                    observed_at: ErrorObservedAt::now(),
                    header_retry: ObservedRetry::Absent,
                    redact: &|text| text.replace("synthetic-secret", "[redacted]"),
                },
            );
            assert_eq!(failure.kind, kind);
            assert_eq!(failure.http_status, Some(status));
            assert_eq!(failure.context.request_id.as_deref(), Some("req-admission"));
            assert_eq!(failure.retry.is_retryable(), retryable);
            if status != 429 {
                assert_eq!(failure.message, "denied for [redacted]");
            }
        }
        endpoint
            .chatgpt_subscription()
            .unwrap()
            .validate_model("test-model", false)
            .unwrap();
    }

    #[test]
    fn http_route_rate_limit_keeps_the_vendor_code_and_longest_wait() {
        let observed_at = ErrorObservedAt::now();
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("12"));
        let context = ProviderErrorContext {
            stage: ProviderFailureStage::Request,
            request_id: None,
            http_status: Some(429),
            observed_at,
            header_retry: ObservedRetry::from_headers(&headers, observed_at),
            redact: &str::to_owned,
        };
        for policy in [
            crate::adapter::ADAPTER.error_policy,
            crate::adapter::COMPATIBLE_ADAPTER.error_policy,
        ] {
            let binding = Some(ErrorPolicyBinding {
                policy,
                wire_api: WireApi::Responses,
                endpoint: None,
            });
            for (body_wait_ms, expected_ms) in [(8_000, 12_000), (20_000, 20_000)] {
                let body = json!({"error": {
                    "code": "route_rate_limit_exceeded",
                    "message": "route busy",
                    "retry_after_ms": body_wait_ms
                }});
                let failure = response_failure(binding, body.to_string().as_bytes(), &context);
                assert_eq!(failure.kind, Kind::RateLimit);
                assert_eq!(failure.code.as_deref(), Some("route_rate_limit_exceeded"));
                assert_eq!(failure.http_status, Some(429));
                assert_eq!(failure.retry.retry_after_ms(), Some(expected_ms));
                assert_eq!(
                    failure.retry_deadline(),
                    Some(observed_at.monotonic + Duration::from_millis(expected_ms))
                );
            }
        }
    }

    #[test]
    fn http_502_fallback_retains_structured_reasons_and_retry_hint() {
        let observed_at = ErrorObservedAt::now();
        let context = ProviderErrorContext {
            stage: ProviderFailureStage::Request,
            request_id: None,
            http_status: Some(502),
            observed_at,
            header_retry: ObservedRetry::Absent,
            redact: &str::to_owned,
        };
        for (policy, cases) in [
            (
                crate::adapter::ADAPTER.error_policy,
                &[
                    ("insufficient_quota", Kind::Quota),
                    ("invalid_api_key", Kind::Authentication),
                ][..],
            ),
            (crate::adapter::COMPATIBLE_ADAPTER.error_policy, &[][..]),
        ] {
            let binding = Some(ErrorPolicyBinding {
                policy,
                wire_api: WireApi::Responses,
                endpoint: None,
            });
            for &(code, kind) in cases
                .iter()
                .chain(&[("invalid_request_error", Kind::InvalidRequest)])
            {
                let body = json!({"error":{"code":code,"retry_after_ms":125}});
                let failure = response_failure(binding, body.to_string().as_bytes(), &context);
                assert_eq!(
                    (failure.kind, failure.retry),
                    (kind, RetryDisposition::Permanent),
                    "{code}"
                );
            }
            // A failing status already proves the request failed, so an unreadable envelope
            // keeps the gateway decision instead of a permanent protocol error.
            let malformed = response_failure(binding, br#"{"error":"invalid shape"}"#, &context);
            assert_eq!(malformed.message, "invalid shape");
            assert_eq!(
                (malformed.kind, malformed.retry.is_retryable()),
                (Kind::ServiceBusy, true)
            );

            let failure = response_failure(
                binding,
                br#"{"error":{"code":"unknown_gateway_code","message":"Gateway failed","retry_after_ms":125}}"#,
                &context,
            );
            assert_eq!(failure.kind, Kind::ServiceBusy);
            assert_eq!(failure.code.as_deref(), Some("unknown_gateway_code"));
            assert_eq!(failure.message, "Gateway failed");
            assert_eq!(
                failure.retry_deadline(),
                Some(observed_at.monotonic + Duration::from_millis(125))
            );
        }
    }

    #[test]
    fn payload_502_does_not_enable_http_gateway_retry() {
        let observed_at = ErrorObservedAt::now();
        let context = |stage, http_status| ProviderErrorContext {
            stage,
            request_id: None,
            http_status,
            observed_at,
            header_retry: ObservedRetry::Absent,
            redact: &str::to_owned,
        };
        let payload = json!({
            "type":"error",
            "error":{"code":"unknown_gateway_code","status_code":502}
        });
        let outcome = |failure: pl_protocol::ProviderFailure| {
            (failure.kind, failure.retry, failure.http_status)
        };
        let outcomes = [
            crate::adapter::ADAPTER.error_policy,
            crate::adapter::COMPATIBLE_ADAPTER.error_policy,
        ]
        .map(|policy| {
            let http = response_failure(
                Some(ErrorPolicyBinding {
                    policy,
                    wire_api: WireApi::Responses,
                    endpoint: None,
                }),
                payload.to_string().as_bytes(),
                &context(ProviderFailureStage::Request, Some(200)),
            );
            let stream = |entry| {
                StreamFrameContext {
                    policy,
                    entry,
                    event_name: None,
                    wire_api: WireApi::Responses,
                    endpoint: None,
                    failure: context(ProviderFailureStage::Stream, None),
                }
                .decode_failure(&payload)
                .unwrap()
            };
            [
                http,
                stream(ProviderErrorEntry::Sse),
                stream(ProviderErrorEntry::WebSocket),
            ]
            .map(outcome)
        });
        const PERMANENT_502: (Kind, RetryDisposition, Option<u16>) =
            (Kind::Unknown, RetryDisposition::Permanent, Some(502));
        assert_eq!(outcomes, [const { [PERMANENT_502; 3] }; 2]);
    }

    #[test]
    fn openai_http_timeout_defaults_remain_policy_specific() {
        for (policy, kind, retryable) in [
            (crate::adapter::ADAPTER.error_policy, Kind::Transport, true),
            (
                crate::adapter::COMPATIBLE_ADAPTER.error_policy,
                Kind::Unknown,
                false,
            ),
        ] {
            let binding = Some(ErrorPolicyBinding {
                policy,
                wire_api: WireApi::ChatCompletions,
                endpoint: None,
            });
            for (status, body) in [
                (408, b"Request Timeout".as_slice()),
                (408, br#"{"error":{"message":"Request Timeout"}}"#),
                (
                    200,
                    br#"{"error":{"message":"Request Timeout","status_code":408}}"#,
                ),
            ] {
                let context = ProviderErrorContext {
                    stage: ProviderFailureStage::Request,
                    request_id: None,
                    http_status: Some(status),
                    observed_at: ErrorObservedAt::now(),
                    header_retry: ObservedRetry::Absent,
                    redact: &str::to_owned,
                };
                let failure = response_failure(binding, body, &context);
                assert_eq!(
                    (failure.kind, failure.retry.is_retryable()),
                    (kind, retryable)
                );
                assert_eq!(failure.http_status, Some(408));
            }
        }
    }

    #[test]
    fn official_http_quota_reason_overrides_429_and_redacts_metadata() {
        let observed_at = ErrorObservedAt::now();
        let mut sensitive = HeaderValue::from_static("Bearer synthetic.provider.credential");
        sensitive.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("authorization", sensitive);
        let diagnostics = RequestDiagnostics::from_headers(&headers);
        let redact = |text: &str| diagnostics.redact_text(text);
        let body = br#"{"error":{"type":"insufficient_quota","code":"billing_hard_limit_reached","message":"account limit for synthetic.provider.credential"}}"#;
        let context = ProviderErrorContext {
            stage: ProviderFailureStage::Request,
            request_id: Some("req-429"),
            http_status: Some(429),
            observed_at,
            header_retry: ObservedRetry::Absent,
            redact: &redact,
        };
        let official = response_failure(
            Some(ErrorPolicyBinding {
                policy: crate::adapter::ADAPTER.error_policy,
                wire_api: WireApi::ChatCompletions,
                endpoint: None,
            }),
            body,
            &context,
        );

        assert_eq!(official.kind, Kind::Quota);
        assert_eq!(official.code.as_deref(), Some("billing_hard_limit_reached"));
        assert_eq!(official.error_type.as_deref(), Some("insufficient_quota"));
        assert_eq!(official.context.request_id.as_deref(), Some("req-429"));
        assert_eq!(official.http_status, Some(429));
        assert_eq!(official.retry, RetryDisposition::Permanent);
        assert_eq!(official.message, "account limit for [REDACTED_CREDENTIAL]");

        let compatible = response_failure(
            Some(ErrorPolicyBinding {
                policy: crate::adapter::COMPATIBLE_ADAPTER.error_policy,
                wire_api: WireApi::ChatCompletions,
                endpoint: None,
            }),
            body,
            &context,
        );
        assert_eq!(compatible.kind, Kind::Unknown);
        assert!(compatible.retry.is_retryable());
    }

    #[test]
    fn connection_limit_code_cannot_override_protected_status_for_any_account() {
        let endpoint = subscription_endpoint();
        for entry in [
            ProviderErrorEntry::HttpResponse,
            ProviderErrorEntry::WebSocket,
        ] {
            for (status, kind, retryable) in [
                (401, Kind::Authentication, false),
                (402, Kind::Unknown, false),
                (403, Kind::Authorization, false),
                (407, Kind::Unknown, false),
                (429, Kind::RateLimit, true),
            ] {
                let body = json!({
                    "type":"error",
                    "status":if entry == ProviderErrorEntry::HttpResponse { 400 } else { status },
                    "error":{"code":"websocket_connection_limit_reached","message":"connection limit"}
                });
                let input = ProviderErrorInput {
                    entry,
                    event_name: None,
                    wire_api: Some(WireApi::Responses),
                    endpoint: Some(&endpoint),
                    http_status: (entry == ProviderErrorEntry::HttpResponse).then_some(status),
                    payload: Some(&body),
                };
                let siwc = OpenAiErrorPolicy.decode_error(input).unwrap().unwrap();
                assert_eq!(siwc.kind, kind, "{entry:?} {status}");
                assert_eq!(siwc.retryable, retryable, "{entry:?} {status}");
                assert_eq!(siwc.recovery, ProviderRecovery::None, "{entry:?} {status}");

                let api_key = OpenAiErrorPolicy
                    .decode_error(ProviderErrorInput {
                        endpoint: None,
                        ..input
                    })
                    .unwrap()
                    .unwrap();
                assert_eq!(api_key.kind, kind, "{entry:?} {status}");
                assert_eq!(api_key.retryable, retryable, "{entry:?} {status}");
            }
        }
    }

    #[test]
    fn connection_limit_code_does_not_hide_a_permanent_error_type() {
        let endpoint = subscription_endpoint();
        for endpoint in [Some(&endpoint), None] {
            for (error_type, kind) in [
                ("invalid_api_key", Kind::Authentication),
                ("permission_denied", Kind::Authorization),
                ("insufficient_quota", Kind::Quota),
            ] {
                let body = json!({
                    "type":"error","status":429,
                    "error":{"code":"websocket_connection_limit_reached","type":error_type,"message":"denied"}
                });
                let classified = OpenAiErrorPolicy
                    .decode_error(ProviderErrorInput {
                        entry: ProviderErrorEntry::WebSocket,
                        event_name: None,
                        wire_api: Some(WireApi::Responses),
                        endpoint,
                        http_status: None,
                        payload: Some(&body),
                    })
                    .unwrap()
                    .unwrap();
                assert_eq!(classified.kind, kind);
                assert!(!classified.retryable);
                assert_eq!(classified.recovery, ProviderRecovery::None);
            }
        }
    }

    #[test]
    fn siwc_continuation_rejection_never_overrides_auth_or_rate_limit_status() {
        let endpoint = subscription_endpoint();
        let observed_at = ErrorObservedAt::now();
        let context = StreamFrameContext {
            policy: crate::adapter::ADAPTER.error_policy,
            entry: ProviderErrorEntry::WebSocket,
            event_name: None,
            wire_api: WireApi::Responses,
            endpoint: Some(&endpoint),
            failure: ProviderErrorContext {
                stage: ProviderFailureStage::Stream,
                request_id: None,
                http_status: None,
                observed_at,
                header_retry: ObservedRetry::Absent,
                redact: &str::to_owned,
            },
        };
        for status in [400, 404, 401, 403, 429] {
            let decoded = context
                .decode_failure(&json!({
                    "type":"error",
                    "status":status,
                    "error":{"code":"previous_response_not_found","message":"expired"}
                }))
                .unwrap();
            assert_eq!(decoded.http_status, Some(status));
            assert_eq!(
                decoded.context.recovery,
                if matches!(status, 400 | 404) {
                    ProviderRecovery::FullContext
                } else {
                    ProviderRecovery::None
                }
            );
        }
    }

    #[test]
    fn responses_failure_uses_payload_status_and_preserves_usage_before_terminal() {
        let adapter = &crate::adapter::ADAPTER;
        let observed_at = ErrorObservedAt::now();
        let context = StreamFrameContext {
            policy: adapter.error_policy,
            entry: ProviderErrorEntry::WebSocket,
            event_name: None,
            wire_api: WireApi::Responses,
            endpoint: None,
            failure: ProviderErrorContext {
                stage: ProviderFailureStage::Stream,
                request_id: Some("req-stream"),
                http_status: None,
                observed_at,
                header_retry: ObservedRetry::Absent,
                redact: &str::to_owned,
            },
        };
        for (value, kind, code) in [
            (
                json!({"error":{"code":1305,"type":"rate_limit_exceeded","status_code":429,"retry_after_ms":45000}}),
                Kind::RateLimit,
                "1305",
            ),
            (
                json!({"type":"response.incomplete","response":{"status":"incomplete","status_code":400,"incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":5,"output_tokens":7}}}),
                Kind::OutputLimit,
                "max_output_tokens",
            ),
            (
                json!({"type":"response.incomplete","response":{"status":"incomplete","status_code":400,"incomplete_details":{"reason":"interrupted"},"usage":{"input_tokens":5,"output_tokens":7}}}),
                Kind::Unknown,
                "interrupted",
            ),
            (
                json!({"type":"response.failed","response":{"status":"failed","status_code":400,"error":{"code":"billing_hard_limit_reached"},"usage":{"input_tokens":5,"output_tokens":7}}}),
                Kind::Quota,
                "billing_hard_limit_reached",
            ),
        ] {
            let mut decoder = pl_model_openai_wire::codec::OPENAI_WIRE_CODEC
                .new_stream_decoder(WireApi::Responses, &Default::default());
            let decoded = decoder.decode_frame(&value.to_string(), &context).unwrap();
            let Some(ModelStreamEvent::Failed { failure }) = decoded.events.last() else {
                panic!("missing terminal failure: {:?}", decoded.events);
            };
            assert!(decoded.reached_terminal);
            assert_eq!(failure.kind, kind);
            assert_eq!(failure.code.as_deref(), Some(code));
            assert_eq!(failure.context.request_id.as_deref(), Some("req-stream"));
            if kind == Kind::RateLimit {
                assert_eq!(failure.http_status, Some(429));
                assert_eq!(
                    failure.retry_deadline(),
                    Some(observed_at.monotonic + Duration::from_secs(45))
                );
            } else {
                assert_eq!(failure.http_status, Some(400));
                assert!(matches!(
                    decoded.events.first(),
                    Some(ModelStreamEvent::Usage { usage, terminal: true })
                        if usage.input_tokens == Some(5) && usage.output_tokens == Some(7)
                ));
                assert!(decoded.usage_capture.is_some());
            }
            assert!(decoder.finish().is_empty());
        }
        for (outer, inner, expected) in [
            (json!({}), json!({"input_tokens":7}), Some(7)),
            (json!({"input_tokens":8}), Value::Null, Some(8)),
            (
                json!({"input_tokens":8}),
                json!({"input_tokens":9}),
                Some(9),
            ),
            (json!({"input_tokens":8}), json!({}), Some(8)),
            (
                json!({"input_tokens":"bad"}),
                json!({"input_tokens":7}),
                Some(7),
            ),
            (
                json!({"input_tokens":8}),
                json!({"input_tokens":"bad"}),
                Some(8),
            ),
            (Value::Null, json!({"input_tokens":0}), Some(0)),
            (Value::Null, Value::Null, None),
        ] {
            let mut decoder = pl_model_openai_wire::codec::OPENAI_WIRE_CODEC
                .new_stream_decoder(WireApi::Responses, &Default::default());
            let completed = json!({"type":"response.completed","usage":outer,"response":{"id":"complete","usage":inner}});
            let decoded = decoder
                .decode_frame(&completed.to_string(), &context)
                .unwrap();
            assert!(decoded.reached_terminal);
            assert!(matches!(
                decoded.events.last(),
                Some(ModelStreamEvent::Completed { .. })
            ));
            let reports = decoded
                .events
                .iter()
                .filter_map(|event| match event {
                    ModelStreamEvent::Usage { usage, terminal } => {
                        Some((usage.input_tokens, usage.output_tokens, *terminal))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                reports,
                expected
                    .map(|input| (Some(input), None, true))
                    .into_iter()
                    .collect::<Vec<_>>(),
                "{completed}"
            );
            assert_eq!(
                decoded
                    .usage_capture
                    .and_then(|capture| capture.usage["input_tokens"].as_u64()),
                expected
            );
        }
    }

    #[test]
    fn chat_output_limit_drains_trailing_usage_before_failure() {
        let adapter = &crate::adapter::ADAPTER;
        let context = StreamFrameContext {
            policy: adapter.error_policy,
            entry: ProviderErrorEntry::Sse,
            event_name: None,
            wire_api: WireApi::ChatCompletions,
            endpoint: None,
            failure: ProviderErrorContext {
                stage: ProviderFailureStage::Stream,
                request_id: Some("req-chat"),
                http_status: None,
                observed_at: ErrorObservedAt::now(),
                header_retry: ObservedRetry::Absent,
                redact: &str::to_owned,
            },
        };
        let mut decoder = pl_model_openai_wire::codec::OPENAI_WIRE_CODEC
            .new_stream_decoder(WireApi::ChatCompletions, &Default::default());
        let partial = decoder.decode_frame(
            r#"{"id":"chat-1","choices":[{"delta":{"content":"partial"},"finish_reason":""}],"usage":{"prompt_tokens":5,"completion_tokens":2}}"#,
            &context,
        ).unwrap();
        assert!(partial.events.iter().any(
            |event| matches!(event, ModelStreamEvent::Usage { usage, terminal: false }
            if usage.input_tokens == Some(5) && usage.output_tokens == Some(2))
        ));
        let stopped = decoder.decode_frame(
            r#"{"id":"chat-1","choices":[{"delta":{"content":" text"},"finish_reason":"length"}],"usage":{"prompt_tokens":5,"completion_tokens":6}}"#,
            &context,
        ).unwrap();
        assert!(!stopped.reached_terminal);
        assert!(stopped.events.iter().any(
            |event| matches!(event, ModelStreamEvent::Usage { usage, terminal: true }
            if usage.input_tokens == Some(5) && usage.output_tokens == Some(6))
        ));
        let decoded = decoder.decode_frame(
            r#"{"id":"chat-1","choices":[],"usage":{"prompt_tokens":5,"completion_tokens":7,"total_tokens":12}}"#,
            &context,
        ).unwrap();
        assert!(decoded.reached_terminal);
        assert!(decoded.usage_capture.is_some());
        let (terminal, before_terminal) = decoded.events.split_last().unwrap();
        assert!(
            matches!(terminal, ModelStreamEvent::Failed { failure } if failure.kind == Kind::OutputLimit)
        );
        assert!(before_terminal.iter().any(
            |event| matches!(event, ModelStreamEvent::Usage { usage, terminal: true }
                if usage.input_tokens == Some(5) && usage.output_tokens == Some(7))
        ));
        assert!(
            !decoded
                .events
                .iter()
                .any(|event| matches!(event, ModelStreamEvent::Completed { .. }))
        );
    }

    #[test]
    fn decoder_preserves_usage_and_first_failure_at_stream_boundaries() {
        let adapter = &crate::adapter::ADAPTER;
        for (api, frames, expected) in [
            (
                WireApi::ChatCompletions,
                vec![
                    (
                        r#"{"choices":[],"usage":{"prompt_tokens":3}}"#,
                        Some((3, false)),
                    ),
                    (r#"{"choices":[],"usage":{}}"#, None),
                    (
                        r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
                        None,
                    ),
                    (
                        r#"{"type":"error","error":{"code":"server_error"},"usage":{"prompt_tokens":5}}"#,
                        Some((5, true)),
                    ),
                ],
                Kind::OutputLimit,
            ),
            (
                WireApi::Responses,
                vec![
                    (
                        r#"{"type":"response.in_progress","response":{"id":"one","usage":{"input_tokens":4}}}"#,
                        Some((4, false)),
                    ),
                    (
                        r#"{"type":"response.completed","response":{"id":"one","status":"failed","error":{"code":"insufficient_quota"}}}"#,
                        None,
                    ),
                ],
                Kind::Protocol,
            ),
            (
                WireApi::Responses,
                vec![(
                    r#"{"type":"response.completed","response":{"id":"one","status":42}}"#,
                    None,
                )],
                Kind::Protocol,
            ),
        ] {
            let mut decoder = pl_model_openai_wire::codec::OPENAI_WIRE_CODEC
                .new_stream_decoder(api, &Default::default());
            let context = StreamFrameContext {
                policy: adapter.error_policy,
                entry: ProviderErrorEntry::Sse,
                event_name: None,
                wire_api: api,
                endpoint: None,
                failure: ProviderErrorContext {
                    stage: ProviderFailureStage::Stream,
                    request_id: Some("req-boundary"),
                    http_status: None,
                    observed_at: ErrorObservedAt::now(),
                    header_retry: ObservedRetry::Absent,
                    redact: &str::to_owned,
                },
            };
            let mut failed = None;
            for (data, usage_expected) in frames {
                let mut reports = Vec::new();
                match decoder.decode_frame(data, &context) {
                    Ok(frame) => {
                        for event in frame.events {
                            match event {
                                ModelStreamEvent::Usage { usage, terminal } => {
                                    reports.push((usage.input_tokens.unwrap(), terminal))
                                }
                                ModelStreamEvent::Failed { failure } => failed = Some(failure),
                                ModelStreamEvent::Completed { .. } => {
                                    panic!("invalid completion was accepted: {data}")
                                }
                                _ => {}
                            }
                        }
                    }
                    Err(error) => failed = error.provider_failure_ref().cloned(),
                }
                assert_eq!(
                    reports,
                    usage_expected.into_iter().collect::<Vec<_>>(),
                    "{data}"
                );
            }
            let failure = failed.unwrap();
            assert_eq!(failure.kind, expected);
            assert!(!failure.retry.is_retryable());
        }
    }

    #[test]
    fn chatgpt_usage_limit_reached_preserves_reset_without_changing_retry_disposition() {
        let observed_at = ErrorObservedAt::now();
        let subscription = subscription_endpoint();
        let sub_binding = Some(ErrorPolicyBinding {
            policy: crate::adapter::ADAPTER.error_policy,
            wire_api: WireApi::Responses,
            endpoint: Some(&subscription),
        });
        let api_endpoint = crate::endpoint::endpoint(None);
        let api_binding = Some(ErrorPolicyBinding {
            policy: crate::adapter::ADAPTER.error_policy,
            wire_api: WireApi::Responses,
            endpoint: Some(&api_endpoint),
        });
        let http_context = ProviderErrorContext {
            stage: ProviderFailureStage::Request,
            request_id: Some("req-usage-limit"),
            http_status: Some(429),
            observed_at,
            header_retry: ObservedRetry::Absent,
            redact: &str::to_owned,
        };

        let body = json!({
            "error": {
                "type": "usage_limit_reached",
                "message": "The usage limit has been reached",
                "plan_type": "plus",
                "resets_at": 1_778_839_243,
                "resets_in_seconds": 756
            }
        });
        let failure = response_failure(sub_binding, body.to_string().as_bytes(), &http_context);
        assert_eq!(failure.kind, Kind::Quota);
        assert_eq!(failure.retry, RetryDisposition::Permanent);
        assert_eq!(failure.retry_deadline(), None);
        assert_eq!(
            failure.details.as_deref(),
            Some(&json!({"resetsAt": 1_778_839_243, "resetsInSeconds": 756}))
        );

        let sse_body = json!({
            "type": "response.failed",
            "response": {
                "error": {
                    "code": "usage_limit_reached",
                    "resets_at": 1_778_839_243
                }
            }
        });
        let stream = StreamFrameContext {
            policy: crate::adapter::ADAPTER.error_policy,
            entry: ProviderErrorEntry::Sse,
            event_name: Some("response.failed"),
            wire_api: WireApi::Responses,
            endpoint: Some(&subscription),
            failure: ProviderErrorContext {
                stage: ProviderFailureStage::Stream,
                request_id: Some("req-sse"),
                http_status: None,
                observed_at,
                header_retry: ObservedRetry::Absent,
                redact: &str::to_owned,
            },
        };
        let streamed = stream
            .decode_failure(&sse_body)
            .expect("expected SSE quota failure");
        assert_eq!(streamed.kind, Kind::Quota);
        assert_eq!(streamed.retry, RetryDisposition::Permanent);
        assert_eq!(streamed.retry_deadline(), None);
        assert_eq!(
            streamed.details.as_deref(),
            Some(&json!({"resetsAt": 1_778_839_243}))
        );

        // Non-quota 429 and non-subscription API calls must not attach reset details.
        let rate_limit = json!({
            "error": {
                "code": "rate_limit_exceeded",
                "resets_at": 1_778_839_243,
                "resets_in_seconds": 756
            }
        });
        let rl_failure = response_failure(
            sub_binding,
            rate_limit.to_string().as_bytes(),
            &http_context,
        );
        assert_eq!(rl_failure.kind, Kind::RateLimit);
        assert!(rl_failure.retry.is_retryable());
        assert_eq!(rl_failure.details, None);

        let api_failure = response_failure(api_binding, body.to_string().as_bytes(), &http_context);
        assert_eq!(api_failure.kind, Kind::Quota);
        assert_eq!(api_failure.details, None);

        // Invalid reset shapes are ignored without breaking error decoding.
        for bad in [json!(0), json!(-5), json!(1778839243.5), json!("soon")] {
            let invalid = json!({
                "error": {
                    "type": "usage_limit_reached",
                    "resets_at": bad,
                    "resets_in_seconds": bad
                }
            });
            let decoded =
                response_failure(sub_binding, invalid.to_string().as_bytes(), &http_context);
            assert_eq!(decoded.kind, Kind::Quota);
            assert_eq!(decoded.details, None);
        }
    }

    #[test]
    fn unreadable_http_error_bodies_keep_policy_specific_status_rules() {
        let observed_at = ErrorObservedAt::now();
        for (policy, expected) in [
            (
                crate::adapter::ADAPTER.error_policy,
                [
                    (502, Kind::ServiceBusy, true),
                    (408, Kind::Transport, true),
                    (429, Kind::Unknown, true),
                ],
            ),
            (
                crate::adapter::COMPATIBLE_ADAPTER.error_policy,
                [
                    (502, Kind::ServiceBusy, true),
                    (408, Kind::Unknown, false),
                    (429, Kind::Unknown, true),
                ],
            ),
        ] {
            let binding = Some(ErrorPolicyBinding {
                policy,
                wire_api: WireApi::Responses,
                endpoint: None,
            });
            for (status, kind, retryable) in expected {
                let failure = response_failure(
                    binding,
                    br#"{"error":42}"#,
                    &ProviderErrorContext {
                        stage: ProviderFailureStage::Request,
                        request_id: None,
                        http_status: Some(status),
                        observed_at,
                        header_retry: ObservedRetry::Absent,
                        redact: &str::to_owned,
                    },
                );
                assert_eq!(
                    (failure.kind, failure.retry.is_retryable()),
                    (kind, retryable),
                    "HTTP {status}"
                );
                assert_eq!(failure.http_status, Some(status));
            }
        }
    }

    #[test]
    fn declared_param_merges_with_reset_details_and_stays_redacted() {
        let body = json!({"error": {
            "type": "usage_limit_reached",
            // A malformed optional hint must not hide the quota reason or its reset time.
            "retry_after_ms": {"unexpected": true},
            "message": "The usage limit has been reached",
            "param": "tools for synthetic-secret",
            "resets_at": 1_778_839_243,
            "resets_in_seconds": 756
        }});
        let context = ProviderErrorContext {
            stage: ProviderFailureStage::Request,
            request_id: None,
            http_status: Some(429),
            observed_at: ErrorObservedAt::now(),
            header_retry: ObservedRetry::Absent,
            redact: &|text| text.replace("synthetic-secret", "[redacted]"),
        };
        let subscription = subscription_endpoint();
        let quota = response_failure(
            Some(ErrorPolicyBinding {
                policy: crate::adapter::ADAPTER.error_policy,
                wire_api: WireApi::Responses,
                endpoint: Some(&subscription),
            }),
            body.to_string().as_bytes(),
            &context,
        );
        assert_eq!(quota.kind, Kind::Quota);
        assert_eq!(
            quota.details.as_deref(),
            Some(&json!({
                "param": "tools for [redacted]",
                "resetsAt": 1_778_839_243,
                "resetsInSeconds": 756
            }))
        );

        // The compatible policy receives the same declared param without reset details.
        let compatible = response_failure(
            Some(ErrorPolicyBinding {
                policy: crate::adapter::COMPATIBLE_ADAPTER.error_policy,
                wire_api: WireApi::Responses,
                endpoint: None,
            }),
            body.to_string().as_bytes(),
            &context,
        );
        assert_eq!(
            compatible.details.as_deref(),
            Some(&json!({"param": "tools for [redacted]"}))
        );
    }

    #[test]
    fn stream_terminal_frames_without_a_reason_fail_without_becoming_quota() {
        let context = StreamFrameContext {
            policy: crate::adapter::ADAPTER.error_policy,
            entry: ProviderErrorEntry::Sse,
            event_name: None,
            wire_api: WireApi::Responses,
            endpoint: None,
            failure: ProviderErrorContext {
                stage: ProviderFailureStage::Stream,
                request_id: None,
                http_status: None,
                observed_at: ErrorObservedAt::now(),
                header_retry: ObservedRetry::Absent,
                redact: &str::to_owned,
            },
        };
        for frame in [
            json!({"type":"response.incomplete","response":{"status":"incomplete"}}),
            json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{}}}),
            json!({"type":"response.failed","response":{"status":"failed","error":{}}}),
            json!({"type":"error","error":{}}),
        ] {
            let mut decoder = pl_model_openai_wire::codec::OPENAI_WIRE_CODEC
                .new_stream_decoder(WireApi::Responses, &Default::default());
            let decoded = decoder.decode_frame(&frame.to_string(), &context).unwrap();
            assert!(decoded.reached_terminal, "{frame}");
            assert!(
                !decoded
                    .events
                    .iter()
                    .any(|event| matches!(event, ModelStreamEvent::Completed { .. })),
                "{frame}"
            );
            let Some(ModelStreamEvent::Failed { failure }) = decoded.events.last() else {
                panic!("a terminal frame must fail: {frame}");
            };
            assert_ne!(failure.kind, Kind::Quota, "{frame}");
            assert!(!failure.retry.is_retryable(), "{frame}");
        }
    }
}
