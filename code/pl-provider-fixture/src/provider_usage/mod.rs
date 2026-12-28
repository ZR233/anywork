//! Loopback quota and gated MCP surfaces for the `provider-usage` scenario.
//!
//! Quota keys are distinguished by Authorization because production usage queries reset
//! the path to `/user/balance` or `/api/monitor/usage/quota/limit`. MCP initialize waits
//! on a release gate until control releases it or shutdown cancels waiting tasks.
//! Catalog discovery uses `GET /v1/models` with Bearer keys without touching quota gates.

mod scenarios;

use super::*;
use axum::http::HeaderMap;
use tokio_util::sync::CancellationToken;

pub use scenarios::{
    BalanceFixtureEntry, BalanceFixtureState, DENIED_QUOTA_CATEGORY, FAST_RATE_LIMITED_CATEGORY,
    FAST_TRANSIENT_CATEGORY, INITIAL_MODELS_KEYLESS_CATEGORY, PLAN_EXPIRED_CATEGORY,
    PLAN_RATE_LIMITED_CATEGORY, PLAN_TRANSIENT_CATEGORY, PlanQuotaFixtureState,
    PlanQuotaWindowFixture, PlanQuotaWindowKind, ProviderUsageControl, ProviderUsageLiveState,
    is_provider_usage_owned_reject,
};
pub(super) use scenarios::{
    ControlRequest, FastQuotaOutcome, INVALID_CONTROL_CATEGORY, PlanQuotaOutcome,
    ProviderUsageGates, ReleaseRequest, deepseek_balance, fast_deepseek_balance,
    is_unexpected_reject, zhipu_quota_envelope,
};

/// Bearer token that hangs DeepSeek `/user/balance` until quota release.
pub const SLOW_QUOTA_KEY: &str = "fixture-usage-slow";
/// Bearer token that returns DeepSeek balance immediately.
pub const FAST_QUOTA_KEY: &str = "fixture-usage-fast";
/// Raw Authorization value that returns Zhipu quota 401.
pub const DENIED_QUOTA_KEY: &str = "fixture-usage-denied";
/// Raw Authorization value that returns a switchable Zhipu quota envelope.
pub const PLAN_QUOTA_KEY: &str = "fixture-usage-plan";
/// Bearer token for the scenario MCP server.
pub const MCP_KEY: &str = "fixture-usage-mcp";

pub const MCP_PATH: &str = "/provider-usage/mcp";
pub const STATE_PATH: &str = "/__provider_usage/state";
pub const RELEASE_PATH: &str = "/__provider_usage/release";
pub const CONTROL_PATH: &str = "/__provider_usage/control";
pub const MCP_TOOL_NAME: &str = "search";

const BALANCE_PATH: &str = "/user/balance";
const ZHIPU_QUOTA_PATH: &str = "/api/monitor/usage/quota/limit";

fn record(
    state: &AppState,
    method: &str,
    path: &str,
    body: Value,
    accepted: bool,
    category: Option<&str>,
) {
    let diagnostic = category.map(|category| RejectDiagnostic {
        category: category.to_owned(),
        expected_method: Some(method.to_owned()),
        expected_path: Some(path.to_owned()),
        expected_kind: "provider_usage".to_owned(),
        expected_prompt: None,
        field: None,
        expected_step: None,
        actual_prompt_present: true,
        prompt_matches_expected: accepted,
        delivery_seen: false,
        tool_output_seen: false,
    });
    state
        .script
        .lock()
        .expect("fixture state poisoned")
        .requests
        .push(RecordedRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body,
            accepted,
            diagnostic,
        });
}

fn record_auth_reject(state: &AppState, path: &str, alias: &str, category: &str) -> Response {
    record(
        state,
        "GET",
        path,
        key_alias_body(alias),
        false,
        Some(category),
    );
    unauthorized()
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    raw_authorization(headers).and_then(|value| {
        value
            .strip_prefix("Bearer ")
            .map(str::trim)
            .filter(|token| !token.is_empty())
    })
}

fn raw_authorization(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

fn key_alias_body(alias: &str) -> Value {
    json!({ "keyAlias": alias })
}

fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({ "error": { "code": code, "message": message } })),
    )
        .into_response()
}

fn unauthorized() -> Response {
    error_response(
        StatusCode::UNAUTHORIZED,
        "invalid_api_key",
        "fixture rejected the credential",
    )
}

fn quota_counter_exhausted(state: &AppState, path: &str, alias: &str) -> Response {
    record(
        state,
        "GET",
        path,
        key_alias_body(alias),
        false,
        Some("provider_usage_counter_exhausted"),
    );
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "quota_counter_exhausted",
        "fixture quota counter exhausted",
    )
}

fn openai_model_list(model_id: &str) -> Value {
    json!({
        "object": "list",
        "data": [{ "id": model_id, "object": "model", "owned_by": "fixture" }],
    })
}

fn transient_failure_response() -> Response {
    error_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "quota_temporarily_unavailable",
        "fixture quota is temporarily unavailable; retry",
    )
}

fn rate_limited_response(code: &str) -> Response {
    error_response(
        StatusCode::TOO_MANY_REQUESTS,
        code,
        "fixture ordinary rate limit; retry later",
    )
}

async fn wait_gate(release: &CancellationToken, stopping: &CancellationToken) {
    tokio::select! {
        () = release.cancelled() => {}
        () = stopping.cancelled() => {}
    }
}

async fn json_body(request: axum::extract::Request) -> Option<Value> {
    let bytes = axum::body::to_bytes(request.into_body(), 1024 * 1024)
        .await
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Immediate OpenAI-compatible catalog for Bundled DeepSeek and Zhipu Coding Plan discovery.
pub(super) async fn models_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (alias, model_id) = match bearer_token(&headers) {
        Some(SLOW_QUOTA_KEY) => ("slow", "fixture-deepseek"),
        Some(FAST_QUOTA_KEY) => ("fast", "fixture-deepseek"),
        Some(PLAN_QUOTA_KEY) => ("plan", "glm-5.3"),
        Some(_) => {
            return record_auth_reject(
                &state,
                "/v1/models",
                "unknown",
                "quota_credential_rejected",
            );
        }
        None => {
            let category = if raw_authorization(&headers).is_none()
                && state.provider_usage.take_initial_keyless_models_allowed()
            {
                INITIAL_MODELS_KEYLESS_CATEGORY
            } else {
                "quota_credential_rejected"
            };
            return record_auth_reject(&state, "/v1/models", "missing", category);
        }
    };
    record(
        &state,
        "GET",
        "/v1/models",
        key_alias_body(alias),
        true,
        None,
    );
    Json(openai_model_list(model_id)).into_response()
}

pub(super) async fn deepseek_balance_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    match bearer_token(&headers) {
        Some(SLOW_QUOTA_KEY) => {
            state.provider_usage.bump_slow();
            record(
                &state,
                "GET",
                BALANCE_PATH,
                key_alias_body("slow"),
                true,
                None,
            );
            wait_gate(&state.provider_usage.quota_release, &state.stopping).await;
            Json(deepseek_balance(
                true,
                &[BalanceFixtureEntry::usd("1.00", "1.00", "0.00")],
            ))
            .into_response()
        }
        Some(FAST_QUOTA_KEY) => {
            let Some(outcome) = state.provider_usage.start_fast_quota() else {
                return quota_counter_exhausted(&state, BALANCE_PATH, "fast");
            };
            let reject_category = match outcome {
                FastQuotaOutcome::TransientFailure => Some(FAST_TRANSIENT_CATEGORY),
                FastQuotaOutcome::RateLimited => Some(FAST_RATE_LIMITED_CATEGORY),
                FastQuotaOutcome::InitialBalance
                | FastQuotaOutcome::RecoveredBalance
                | FastQuotaOutcome::Available(_)
                | FastQuotaOutcome::Unavailable(_) => None,
            };
            record(
                &state,
                "GET",
                BALANCE_PATH,
                key_alias_body("fast"),
                reject_category.is_none(),
                reject_category,
            );
            match outcome {
                FastQuotaOutcome::InitialBalance => {
                    Json(fast_deepseek_balance("88.00", "8.00")).into_response()
                }
                FastQuotaOutcome::RecoveredBalance => {
                    Json(fast_deepseek_balance("89.00", "9.00")).into_response()
                }
                FastQuotaOutcome::Available(balances) => {
                    Json(deepseek_balance(true, &balances)).into_response()
                }
                FastQuotaOutcome::Unavailable(balances) => {
                    Json(deepseek_balance(false, &balances)).into_response()
                }
                FastQuotaOutcome::TransientFailure => transient_failure_response(),
                FastQuotaOutcome::RateLimited => rate_limited_response("rate_limit_exceeded"),
            }
        }
        Some(_) => record_auth_reject(&state, BALANCE_PATH, "unknown", "quota_credential_rejected"),
        None => record_auth_reject(&state, BALANCE_PATH, "missing", "quota_credential_rejected"),
    }
}

pub(super) async fn zhipu_quota_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match raw_authorization(&headers) {
        Some(DENIED_QUOTA_KEY) => {
            state.provider_usage.bump_denied();
            record_auth_reject(&state, ZHIPU_QUOTA_PATH, "denied", DENIED_QUOTA_CATEGORY)
        }
        Some(PLAN_QUOTA_KEY) => {
            let Some(outcome) = state.provider_usage.start_plan_quota() else {
                return quota_counter_exhausted(&state, ZHIPU_QUOTA_PATH, "plan");
            };
            let reject_category = match outcome {
                PlanQuotaOutcome::TransientFailure => Some(PLAN_TRANSIENT_CATEGORY),
                PlanQuotaOutcome::RateLimited => Some(PLAN_RATE_LIMITED_CATEGORY),
                PlanQuotaOutcome::Expired { .. } => Some(PLAN_EXPIRED_CATEGORY),
                PlanQuotaOutcome::DefaultEnvelope | PlanQuotaOutcome::Snapshot { .. } => None,
            };
            record(
                &state,
                "GET",
                ZHIPU_QUOTA_PATH,
                key_alias_body("plan"),
                reject_category.is_none(),
                reject_category,
            );
            match outcome {
                PlanQuotaOutcome::DefaultEnvelope => Json(zhipu_quota_envelope()).into_response(),
                PlanQuotaOutcome::Snapshot { level, windows } => Json(json!({
                    "success": true,
                    "code": 200,
                    "msg": "ok",
                    "data": {
                        "level": level.unwrap_or_else(|| "fixture-plan".to_owned()),
                        "limits": windows.iter().map(PlanQuotaWindowFixture::to_wire).collect::<Vec<_>>(),
                    },
                }))
                .into_response(),
                PlanQuotaOutcome::Expired { code, message } => Json(json!({
                    "success": false,
                    "code": code,
                    "msg": message,
                }))
                .into_response(),
                PlanQuotaOutcome::TransientFailure => transient_failure_response(),
                PlanQuotaOutcome::RateLimited => rate_limited_response("1302"),
            }
        }
        Some(_) => record_auth_reject(
            &state,
            ZHIPU_QUOTA_PATH,
            "unknown",
            "quota_credential_rejected",
        ),
        None => record_auth_reject(
            &state,
            ZHIPU_QUOTA_PATH,
            "missing",
            "quota_credential_rejected",
        ),
    }
}

pub(super) async fn live_state(State(state): State<AppState>) -> Response {
    let snapshot = state.provider_usage.snapshot();
    record(
        &state,
        "GET",
        STATE_PATH,
        key_alias_body("control"),
        true,
        None,
    );
    Json(snapshot).into_response()
}

pub(super) async fn control(
    State(state): State<AppState>,
    Json(request): Json<ControlRequest>,
) -> Response {
    let (action, outcome) = match request {
        ControlRequest::FailNextFastQuota {} => (
            "failNextFastQuota",
            state
                .provider_usage
                .arm_fast_quota_failure()
                .ok_or_else(|| {
                    (
                        StatusCode::CONFLICT,
                        "provider_usage_fast_failure_already_armed",
                        "fast_quota_failure_already_armed",
                        "the prepared fast quota failure has not been consumed".to_owned(),
                    )
                }),
        ),
        ControlRequest::SetFastBalance { state: next } => (
            "setFastBalance",
            state
                .provider_usage
                .set_fast_balance(next)
                .map_err(|error| {
                    (
                        StatusCode::BAD_REQUEST,
                        INVALID_CONTROL_CATEGORY,
                        "invalid_balance_fixture_state",
                        error.to_string(),
                    )
                }),
        ),
        ControlRequest::SetPlanQuota { state: next } => (
            "setPlanQuota",
            state.provider_usage.set_plan_quota(next).map_err(|error| {
                (
                    StatusCode::BAD_REQUEST,
                    INVALID_CONTROL_CATEGORY,
                    "invalid_plan_quota_fixture_state",
                    error.to_string(),
                )
            }),
        ),
    };
    record(
        &state,
        "POST",
        CONTROL_PATH,
        json!({ "action": action, "keyAlias": "control" }),
        outcome.is_ok(),
        outcome.as_ref().err().map(|(_, category, _, _)| *category),
    );
    match outcome {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err((status, _, code, message)) => error_response(status, code, &message),
    }
}

pub(super) async fn release(
    State(state): State<AppState>,
    Json(request): Json<ReleaseRequest>,
) -> Response {
    let snapshot = state.provider_usage.release(request.quota, request.mcp);
    record(
        &state,
        "POST",
        RELEASE_PATH,
        json!({ "quota": request.quota, "mcp": request.mcp, "keyAlias": "control" }),
        true,
        None,
    );
    Json(snapshot).into_response()
}

pub(super) async fn mcp_get() -> Response {
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

pub(super) async fn mcp_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
) -> Response {
    let Some(body) = json_body(request).await else {
        record(
            &state,
            "POST",
            MCP_PATH,
            Value::Null,
            false,
            Some("mcp_invalid_json"),
        );
        return StatusCode::BAD_REQUEST.into_response();
    };
    if bearer_token(&headers) != Some(MCP_KEY) {
        record(
            &state,
            "POST",
            MCP_PATH,
            json!({ "keyAlias": "unknown", "method": body.get("method") }),
            false,
            Some("mcp_credential_rejected"),
        );
        return unauthorized();
    }
    let method = body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    match method.as_str() {
        "server/discover" => {
            record(
                &state,
                "POST",
                MCP_PATH,
                body,
                true,
                Some("mcp_legacy_fallback"),
            );
            jsonrpc_error(id, -32601, "server/discover is not supported")
        }
        "initialize" => {
            let version = body
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2025-11-25")
                .to_owned();
            state.provider_usage.bump_mcp();
            record(
                &state,
                "POST",
                MCP_PATH,
                json!({ "keyAlias": "mcp", "method": "initialize" }),
                true,
                None,
            );
            wait_gate(&state.provider_usage.mcp_release, &state.stopping).await;
            jsonrpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "fixture-provider-usage", "version": "0.1.0" },
                }),
            )
        }
        "notifications/initialized" => {
            record(&state, "POST", MCP_PATH, body, true, None);
            StatusCode::ACCEPTED.into_response()
        }
        "tools/list" => {
            record(&state, "POST", MCP_PATH, body, true, None);
            jsonrpc_ok(id, json!({ "tools": [mcp_tool_spec()] }))
        }
        "tools/call" => {
            let name = body
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let query = body
                .pointer("/params/arguments/query")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            if name != MCP_TOOL_NAME || query.is_empty() {
                record(
                    &state,
                    "POST",
                    MCP_PATH,
                    body,
                    false,
                    Some("mcp_tool_call_invalid"),
                );
                return jsonrpc_error(id, -32602, "unsupported tools/call");
            }
            record(&state, "POST", MCP_PATH, body, true, None);
            jsonrpc_ok(
                id,
                json!({
                    "content": [{
                        "type": "text",
                        "text": format!("fixture provider-usage search result for {query}"),
                    }],
                    "isError": false,
                }),
            )
        }
        _ => {
            record(
                &state,
                "POST",
                MCP_PATH,
                body,
                false,
                Some("mcp_unknown_method"),
            );
            jsonrpc_error(id, -32601, "method not found")
        }
    }
}

fn jsonrpc_ok(id: Value, result: Value) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Response {
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    }))
    .into_response()
}

fn mcp_tool_spec() -> Value {
    json!({
        "name": MCP_TOOL_NAME,
        "description": "Read-only fixture search tool for provider-usage MCP isolation.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Search query" }
            },
            "required": ["query"],
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reject_sample(path: &str, alias: &str, category: &str) -> RecordedRequest {
        RecordedRequest {
            method: "GET".to_owned(),
            path: path.to_owned(),
            body: key_alias_body(alias),
            accepted: false,
            diagnostic: Some(RejectDiagnostic {
                category: category.to_owned(),
                expected_method: Some("GET".to_owned()),
                expected_path: Some(path.to_owned()),
                expected_kind: "provider_usage".to_owned(),
                expected_prompt: None,
                field: None,
                expected_step: None,
                actual_prompt_present: true,
                prompt_matches_expected: false,
                delivery_seen: false,
                tool_output_seen: false,
            }),
        }
    }

    #[test]
    fn owned_reject_matches_only_exact_fixture_branches() {
        for (path, alias, category) in [
            (ZHIPU_QUOTA_PATH, "denied", DENIED_QUOTA_CATEGORY),
            (BALANCE_PATH, "fast", FAST_TRANSIENT_CATEGORY),
            (BALANCE_PATH, "fast", FAST_RATE_LIMITED_CATEGORY),
            (ZHIPU_QUOTA_PATH, "plan", PLAN_TRANSIENT_CATEGORY),
            (ZHIPU_QUOTA_PATH, "plan", PLAN_RATE_LIMITED_CATEGORY),
            (ZHIPU_QUOTA_PATH, "plan", PLAN_EXPIRED_CATEGORY),
            ("/v1/models", "missing", INITIAL_MODELS_KEYLESS_CATEGORY),
        ] {
            assert!(
                is_provider_usage_owned_reject(&reject_sample(path, alias, category)),
                "expected owned reject for {path} {alias} {category}"
            );
        }
        for (path, alias, category) in [
            (BALANCE_PATH, "unknown", "quota_credential_rejected"),
            ("/v1/models", "missing", "quota_credential_rejected"),
            ("/v1/models", "unknown", "quota_credential_rejected"),
            ("/v1/models", "unknown", INITIAL_MODELS_KEYLESS_CATEGORY),
            (BALANCE_PATH, "missing", INITIAL_MODELS_KEYLESS_CATEGORY),
            (BALANCE_PATH, "plan", PLAN_RATE_LIMITED_CATEGORY),
            (ZHIPU_QUOTA_PATH, "plan", INVALID_CONTROL_CATEGORY),
        ] {
            assert!(!is_provider_usage_owned_reject(&reject_sample(
                path, alias, category
            )));
        }
    }

    #[test]
    fn plan_window_validates_millis_overflow_and_formats_wire_fields() -> Result<()> {
        let window =
            PlanQuotaWindowFixture::new(PlanQuotaWindowKind::FiveHour, 100.0, Some(1_700_000_123));
        window.validate()?;
        let wire = window.to_wire();
        assert_eq!(wire["type"], "TOKENS_LIMIT");
        assert_eq!(wire["unit"], 3);
        assert_eq!(wire["number"], 5);
        assert_eq!(wire["percentage"], 100.0);
        assert_eq!(wire["nextResetTime"], 1_700_000_123_000_i64);
        assert!(
            PlanQuotaWindowFixture::new(PlanQuotaWindowKind::Weekly, 50.0, Some(i64::MAX))
                .validate()
                .is_err()
        );
        let mcp =
            PlanQuotaWindowFixture::new(PlanQuotaWindowKind::McpMonthly, 100.0, None).to_wire();
        assert_eq!(mcp["type"], "TIME_LIMIT");
        assert!(mcp.get("nextResetTime").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn control_handle_switches_modes_overrides_one_shot_arm_and_notifies_waiters()
    -> Result<()> {
        let server = FixtureServer::start_with_options(
            Vec::new(),
            FixtureOptions {
                provider_usage: true,
                ..Default::default()
            },
        )
        .await?;
        let control = server
            .provider_usage()
            .context("provider_usage handle must exist when enabled")?;
        control.arm_fast_quota_failure()?;
        assert!(control.snapshot().fast_quota_failure_armed);
        control.set_fast_balance(BalanceFixtureState::Unavailable {
            balances: vec![BalanceFixtureEntry::usd("0.00", "0.00", "0.00")],
        })?;
        assert!(!control.snapshot().fast_quota_failure_armed);
        assert_eq!(control.snapshot().fast_quota_mode, "unavailable");

        let waiter = control.clone();
        let url = format!(
            "{}{BALANCE_PATH}",
            server.base_url().strip_suffix("/v1").unwrap()
        );
        let handle = tokio::spawn(async move {
            waiter
                .wait_for_state(
                    |state| state.fast_quota_succeeded == 1,
                    Duration::from_secs(5),
                )
                .await
        });
        let body: Value = reqwest::Client::new()
            .get(url)
            .bearer_auth(FAST_QUOTA_KEY)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(body["is_available"], false);
        assert_eq!(body["balance_infos"][0]["total_balance"], "0.00");
        let observed = handle.await??;
        assert_eq!(observed.fast_quota_succeeded, 1);
        assert_eq!(observed.fast_quota_started, 1);
        server.finish().await?;
        Ok(())
    }

    #[tokio::test]
    async fn initial_keyless_models_get_rejects_and_is_one_shot() -> Result<()> {
        let server = FixtureServer::start_with_options(
            Vec::new(),
            FixtureOptions {
                provider_usage: true,
                ..Default::default()
            },
        )
        .await?;
        let control = server
            .provider_usage()
            .context("provider_usage handle must exist when enabled")?;
        let client = reqwest::Client::new();
        let root = server.base_url().strip_suffix("/v1").unwrap().to_owned();
        let models_url = format!("{root}/v1/models");
        let balance_url = format!("{root}{BALANCE_PATH}");

        assert_eq!(
            client.get(&models_url).send().await?.status(),
            StatusCode::UNAUTHORIZED
        );
        control.allow_initial_keyless_models_get();
        assert_eq!(
            client
                .get(&models_url)
                .header(header::AUTHORIZATION, "Basic invalid")
                .send()
                .await?
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client.get(&models_url).send().await?.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client.get(&models_url).send().await?.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client.get(&balance_url).send().await?.status(),
            StatusCode::UNAUTHORIZED
        );
        let recorded = server.shutdown().await?.requests;
        let cats: Vec<Option<&str>> = recorded
            .iter()
            .map(|req| req.diagnostic.as_ref().map(|d| d.category.as_str()))
            .collect();
        assert_eq!(
            cats,
            vec![
                Some("quota_credential_rejected"),
                Some("quota_credential_rejected"),
                Some(INITIAL_MODELS_KEYLESS_CATEGORY),
                Some("quota_credential_rejected"),
                Some("quota_credential_rejected"),
            ]
        );
        assert!(recorded.iter().all(|req| !req.accepted));
        assert_eq!(
            recorded
                .iter()
                .filter(|req| is_provider_usage_owned_reject(req))
                .count(),
            1
        );
        Ok(())
    }
}
