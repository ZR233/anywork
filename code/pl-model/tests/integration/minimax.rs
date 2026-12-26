//! MiniMax calls through the public account catalog and completion client. No live API access.
use std::time::Duration;

use pl_model::{
    completion::{
        AttachmentInput, AttachmentModality, AttachmentSource, CompletionRequest, ContentPart,
        Message, MessageContent, MessageRole, ReasoningConfig, ToolResultRecord, ToolSpec,
    },
    config::{
        AccountConfig, AccountId, AgentModelConfig, AgentRoleId, BillingKind, ModelRouteConfig,
        ResolvedModelRoute, builtin_account_catalog,
    },
    model::{
        AccountTariff, BillingPolicy, ChargeEvidence, CostUnknownReason, CostValue, ModelModality,
        ModelPricing, UsageReport, account_usage, parse_decimal,
    },
    protocol::{
        FileUploadCapability,
        discovery::{ModelCatalogQuery, ModelCatalogQueryResult},
        providers::minimax::{self, AccountKind, Region},
    },
    runtime::{ModelInvocationContext, TextSummaryRequest, new_with_account_id},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

const M4: &str = "MiniMax-M4";
const FLASH: &str = "MiniMax-M3.1-Flash";
const M3: &str = "MiniMax-M3";
const TOKEN: &str = "minimax-local-fixture-key";

struct Loopback(TcpListener);

impl Loopback {
    async fn new() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    fn base(&self) -> String {
        format!("http://{}/prefix/v1", self.0.local_addr().unwrap())
    }

    async fn reply(&self, method_and_path: &str, status: u16, mime: &str, body: &str) -> Vec<u8> {
        self.reply_with_token(method_and_path, status, mime, body, TOKEN)
            .await
    }

    async fn reply_with_token(
        &self,
        method_and_path: &str,
        status: u16,
        mime: &str,
        body: &str,
        token: &str,
    ) -> Vec<u8> {
        let (socket, _) = self.0.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
                assert!(length < 32_768);
            }
            head.push_str(&line);
        }
        assert_eq!(
            head.lines().next().unwrap(),
            format!("{method_and_path} HTTP/1.1")
        );
        assert!(
            head.lines().any(|line| {
                line.split_once(':').is_some_and(|(name, value)| {
                    name.eq_ignore_ascii_case("authorization")
                        && value.trim() == format!("Bearer {token}")
                })
            }),
            "{head}"
        );
        let mut request = vec![0; length];
        socket.read_exact(&mut request).await.unwrap();
        socket.get_mut().write_all(format!(
            "HTTP/1.1 {status} Test\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len(),
        ).as_bytes()).await.unwrap();
        request
    }

    async fn chat(&self, frames: &[Value]) -> Value {
        self.chat_with_token(frames, TOKEN).await
    }

    async fn chat_with_token(&self, frames: &[Value], token: &str) -> Value {
        let mut body = String::new();
        for frame in frames {
            body.push_str(&format!("data: {frame}\n\n"));
        }
        body.push_str("data: [DONE]\n\n");
        serde_json::from_slice(
            &self
                .reply_with_token(
                    "POST /prefix/v1/chat/completions",
                    200,
                    "text/event-stream",
                    &body,
                    token,
                )
                .await,
        )
        .unwrap()
    }
}

fn user(content: MessageContent) -> Message {
    Message {
        role: MessageRole::User,
        content,
        reasoning_content: None,
        tool_calls: None,
        tool_result: None,
        presentation: Default::default(),
        metadata: Default::default(),
    }
}

fn resolve_fixture(account: AccountConfig) -> pl_model::Result<ResolvedModelRoute> {
    let account_id = AccountId::new("fixture").unwrap();
    let selector = ModelRouteConfig {
        account_id: account_id.clone(),
        model_id: M4.into(),
        effort: None,
    };
    AgentModelConfig {
        accounts: [(account_id, account)].into(),
        routes: Default::default(),
    }
    .resolve_route(AgentRoleId::new("fixture").unwrap(), &selector)
}

#[test]
fn wrong_minimax_key_fails_endpoint_and_frozen_route_but_missing_key_is_repairable() {
    let registry = builtin_account_catalog().unwrap();
    for (template, good, wrong) in [
        ("minimax", "sk-api-test-only", "sk-cp-DO-NOT-PRINT"),
        ("minimax-cn", "sk-api-test-only", "sk-cp-DO-NOT-PRINT"),
        ("minimax-m-plan", "sk-cp-test-only", "sk-api-DO-NOT-PRINT"),
        (
            "minimax-cn-m-plan",
            "sk-cp-test-only",
            "sk-api-DO-NOT-PRINT",
        ),
    ] {
        let mut account = registry
            .templates
            .iter()
            .find(|item| item.id.as_str() == template)
            .unwrap()
            .account
            .clone();
        account.bearer_token_env = None;
        assert!(
            account
                .validate_declarations(&AccountId::new("fixture").unwrap())
                .is_ok()
        );
        assert!(account.to_endpoint().unwrap().bearer_token.is_none());
        for key in [good, "legacy-test-only"] {
            account.bearer_token = Some(key.into());
            let route = resolve_fixture(account.clone()).unwrap();
            assert_eq!(route.endpoint.bearer_token.as_deref(), Some(key));
        }
        account.bearer_token = Some(wrong.into());
        account.billing_policy = Some(BillingPolicy::NoCharge);
        for error in [
            account.to_endpoint().unwrap_err(),
            resolve_fixture(account.clone()).unwrap_err(),
        ] {
            assert_wrong_key(error);
        }
        account.bearer_token = Some(good.into());
        account.http_headers = Some([("aUtHoRiZaTiOn".into(), format!("bEaReR {wrong}"))].into());
        assert_wrong_key(account.to_endpoint().unwrap_err());

        account.http_headers = None;
        assert!(account.catalog.bundled.is_some());
        account.catalog.models.insert(
            M4.into(),
            serde_json::from_value(json!({
                "manual":true, "headers":{"Authorization":format!("Bearer {wrong}")}
            }))
            .unwrap(),
        );
        assert!(
            account.to_endpoint().is_ok(),
            "account-only use has no model headers"
        );
        assert_wrong_key(resolve_fixture(account).unwrap_err());
    }
}

fn assert_wrong_key(error: pl_model::PureError) {
    assert!(matches!(error, pl_model::PureError::ConfigError(_)));
    assert!(error.to_string().contains("accounts cannot use"));
    assert!(!format!("{error:?} {error}").contains("DO-NOT-PRINT"));
}

#[test]
fn environment_key_is_checked_after_explicit_key_precedence() {
    // Use a separate test process rather than mutating the environment around parallel tests.
    const ENV: &str = "ANYWORK_TEST_MINIMAX_V3_EFFECTIVE_CREDENTIAL";
    if std::env::var_os(ENV).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "minimax::environment_key_is_checked_after_explicit_key_precedence",
            ])
            .env(ENV, "sk-api-DO-NOT-PRINT")
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "isolated environment regression failed, status: {}",
            child.status
        );
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
        return;
    }
    let mut account = builtin_account_catalog()
        .unwrap()
        .templates
        .into_iter()
        .find(|template| template.id.as_str() == "minimax-m-plan")
        .unwrap()
        .account;
    account.bearer_token_env = Some(ENV.into());
    assert_wrong_key(account.to_endpoint().unwrap_err());
    assert_wrong_key(resolve_fixture(account.clone()).unwrap_err());
    account.bearer_token = Some("sk-cp-preferred-test-only".into());
    assert_eq!(
        resolve_fixture(account)
            .unwrap()
            .endpoint
            .bearer_token
            .as_deref(),
        Some("sk-cp-preferred-test-only")
    );
}

#[tokio::test]
async fn delegated_minimax_key_is_checked_when_the_endpoint_resolves_it() {
    use pl_protocol::credential::{BearerCredential, TokenFuture};

    struct DelegatedFixture(&'static str);
    impl BearerCredential for DelegatedFixture {
        fn registration_id(&self) -> &str {
            "test-registration"
        }

        fn workspace_id(&self) -> Option<&str> {
            None
        }

        fn token<'a>(&'a self, _resource: &'a str) -> TokenFuture<'a> {
            Box::pin(std::future::ready(Ok(self.0.into())))
        }
    }

    let mut account = builtin_account_catalog()
        .unwrap()
        .templates
        .into_iter()
        .find(|template| template.id.as_str() == "minimax")
        .unwrap()
        .account;
    account.bearer_token_env = None;
    account.delegated_authorization = Some(pl_model::protocol::EndpointAuthorization::new(
        DelegatedFixture("sk-cp-DO-NOT-PRINT"),
    ));
    let route = resolve_fixture(account.clone()).unwrap();
    assert_wrong_key(route.endpoint.resolve_bearer_token().await.unwrap_err());
    account.delegated_authorization = Some(pl_model::protocol::EndpointAuthorization::new(
        DelegatedFixture("legacy-delegated-fixture"),
    ));
    let endpoint = account.to_endpoint().unwrap();
    assert_eq!(
        endpoint.resolve_bearer_token().await.unwrap().as_deref(),
        Some("legacy-delegated-fixture")
    );
}

#[test]
fn minimax_templates_publish_four_distinct_identities_with_two_shared_catalogs() {
    let registry = builtin_account_catalog().unwrap();
    let snapshot = registry.snapshot().unwrap();
    let expected = [
        (
            "minimax",
            "MiniMax API",
            "MINIMAX_API_KEY",
            "minimax",
            Region::Global,
            AccountKind::Api,
            BillingKind::Metered,
            "https://api.minimax.io/v1",
        ),
        (
            "minimax-cn",
            "MiniMax China API",
            "MINIMAX_CN_API_KEY",
            "minimax-cn",
            Region::China,
            AccountKind::Api,
            BillingKind::Metered,
            "https://api.minimax.cn/v1",
        ),
        (
            "minimax-m-plan",
            "MiniMax M Plan",
            "MINIMAX_M_PLAN_API_KEY",
            "minimax",
            Region::Global,
            AccountKind::MPlan,
            BillingKind::Subscription,
            "https://api.minimax.io/v1",
        ),
        (
            "minimax-cn-m-plan",
            "MiniMax China M Plan",
            "MINIMAX_CN_M_PLAN_API_KEY",
            "minimax-cn",
            Region::China,
            AccountKind::MPlan,
            BillingKind::Subscription,
            "https://api.minimax.cn/v1",
        ),
    ];
    assert_eq!(
        snapshot
            .templates
            .iter()
            .filter(|template| template.protocol == "minimax")
            .count(),
        expected.len()
    );
    for (id, name, env, catalog, region, kind, billing, base_url) in expected {
        assert_eq!(minimax::account_template(id), Some((region, kind)));
        let descriptor = snapshot
            .templates
            .iter()
            .find(|template| template.id == id)
            .unwrap();
        assert_eq!(descriptor.protocol, "minimax");
        assert_eq!(descriptor.display_name, name);
        assert_eq!(descriptor.base_url, base_url);
        assert_eq!(descriptor.credential.env_var.as_deref(), Some(env));
        assert_eq!(descriptor.icon_key, None);
        assert!(descriptor.supports_model_discovery);
        assert_eq!(descriptor.default_billing_kind, billing);
        assert_eq!(descriptor.model_catalog_id, catalog);
        assert_eq!(descriptor.suggested_model_id, M4);
        let entry = registry
            .templates
            .iter()
            .find(|template| template.id.as_str() == id)
            .unwrap();
        assert_eq!(entry.account.bearer_token_env.as_deref(), Some(env));
        assert!(
            entry.account.billing_policy.is_none(),
            "default is not a persisted override"
        );

        let mut account = entry.account.clone();
        let models = account.effective_catalog(None).unwrap();
        for (model_id, output, threshold) in [(M4, 262_144, 735_808), (FLASH, 524_288, 473_664)] {
            let entry = models
                .iter()
                .find(|entry| entry.model.spec.metadata.model_id == model_id)
                .unwrap();
            assert_eq!(entry.model.spec.metadata.context_window, Some(1_000_000));
            assert_eq!(
                entry.model.spec.metadata.max_context_window,
                Some(1_000_000)
            );
            assert_eq!(entry.model.spec.max_output_tokens, Some(output));
            assert_eq!(
                entry.context.auto_compact_limit,
                Some(threshold),
                "{id}/{model_id}"
            );
        }
        for (override_limit, expected_limit) in [(Some(800_000), 800_000), (None, 735_808)] {
            account
                .set_model_auto_compact_override(M4, override_limit)
                .unwrap();
            let models = account.effective_catalog(None).unwrap();
            let model = models
                .iter()
                .find(|entry| entry.model.spec.metadata.model_id == M4)
                .unwrap();
            assert_eq!(
                model.context.auto_compact_limit,
                Some(expected_limit),
                "{id}/{M4}"
            );
        }
    }
    assert_eq!(minimax::account_template("https://api.minimax.io/v1"), None);
    assert_eq!(minimax::account_template("minimax-cn-other"), None);
}

#[test]
fn minimax_subscription_keeps_reference_rates_but_does_not_estimate_call_cost() {
    let catalog = builtin_account_catalog().unwrap();
    for (id, currency) in [("minimax-m-plan", "USD"), ("minimax-cn-m-plan", "CNY")] {
        let mut account = catalog
            .templates
            .iter()
            .find(|template| template.id.as_str() == id)
            .unwrap()
            .account
            .clone();
        account.bearer_token_env = None;
        account.bearer_token = Some("sk-cp-test-only".into());
        let usage = || UsageReport {
            input_tokens: Some(1000),
            output_tokens: Some(200),
            cache_read_tokens: Some(800),
            total_tokens: Some(1200),
            ..Default::default()
        };
        assert_eq!(account.billing_kind().unwrap(), BillingKind::Subscription);
        let m4 = account
            .effective_catalog(None)
            .unwrap()
            .into_iter()
            .find(|entry| entry.model.spec.metadata.model_id == M4)
            .unwrap()
            .model;
        let ModelPricing::Rates {
            currency: standard_currency,
            ..
        } = &m4.rates.standard_tariffs.first().unwrap().pricing
        else {
            panic!("expected the published regional rates");
        };
        assert_eq!(standard_currency.as_str(), currency);
        for (override_policy, reason) in [
            (None, CostUnknownReason::UnknownQuotaConsumption),
            (
                Some(BillingPolicy::Unknown),
                CostUnknownReason::UnknownBillingPolicy,
            ),
        ] {
            account.billing_policy = override_policy;
            let route = resolve_fixture(account.clone()).unwrap();
            let costs = account_usage(usage(), &route.billing_context, &ChargeEvidence::None).costs;
            assert!(matches!(costs.standard.value, CostValue::Known { .. }));
            assert_eq!(costs.actual.value, CostValue::Unknown { reason }, "{id}");
        }

        account.billing_policy = Some(BillingPolicy::Metered {
            tariff: AccountTariff::Standard,
        });
        let route = resolve_fixture(account.clone()).unwrap();
        assert!(matches!(
            account_usage(usage(), &route.billing_context, &ChargeEvidence::None)
                .costs
                .actual
                .value,
            CostValue::Known { .. }
        ));

        account.base_url = "https://gateway.example.invalid/v1".into();
        assert_eq!(
            account.inferred_billing_kind().unwrap(),
            BillingKind::Unknown
        );
        assert_eq!(account.billing_kind().unwrap(), BillingKind::Metered);
        let route = resolve_fixture(account).unwrap();
        assert_eq!(
            route.endpoint.service_capabilities.files,
            FileUploadCapability::NONE
        );
        assert!(route.model.rates.standard_tariffs.is_empty());
    }
}

#[tokio::test]
async fn official_templates_keep_separate_prices_and_discovery_only_adds_declared_ids() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let registry = builtin_account_catalog().unwrap();
        for (region, official_base, currency, prices) in [
            ("minimax", "https://api.minimax.io/v1", "USD", [("0.80","3.10","0.05"),("0.15","0.60","0.015")]),
            ("minimax-cn", "https://api.minimax.cn/v1", "CNY", [("5.0","20.0","0.30"),("1.0","4.0","0.10")]),
        ] {
            let template = registry.templates.iter().find(|t| t.id.as_str() == region).unwrap();
            let mut account = template.account.clone();
            let bundled = account.effective_catalog(None).unwrap();
            assert_eq!(bundled.len(), 2);
            assert_eq!(template.service_capabilities.files.as_str(), "minimax");
            for ((id, output), (input_rate, output_rate, read_rate)) in [(M4,262_144), (FLASH,524_288)].into_iter().zip(prices) {
                let model = &bundled.iter().find(|entry| entry.model.spec.metadata.model_id == id).unwrap().model;
                assert_eq!(model.spec.metadata.context_window, Some(1_000_000));
                assert_eq!(model.spec.max_output_tokens, Some(output));
                let tariff = model.rates.standard_tariffs.first().unwrap();
                let ModelPricing::Rates { currency: rate_currency, tiers, .. } = &tariff.pricing
                else {
                    panic!("expected published rates");
                };
                assert_eq!(rate_currency.as_str(), currency);
                let host = if currency == "USD" { "platform.minimax.io" } else { "platform.minimax.cn" };
                assert_eq!(tariff.source.reference, format!("https://{host}/docs/pricing/overview.md"));
                assert_eq!(tariff.source.verified_at, 1_796_601_600);
                let tier = &tiers[0];
                assert_eq!((tier.input_per_mtok,tier.output_per_mtok,tier.cache_read_per_mtok,tier.cache_write_per_mtok), (parse_decimal(input_rate).unwrap(), parse_decimal(output_rate).unwrap(), Some(parse_decimal(read_rate).unwrap()), None));
            }

            // Updating the host revokes the official rates and upload; it does not silently
            // switch to the other region. A real HTTP directory only contributes known fields.
            let other = if region == "minimax" { "https://api.minimax.cn/v1" } else { "https://api.minimax.io/v1" };
            account.base_url = other.into();
            assert_eq!(account.service_capabilities().unwrap().files, FileUploadCapability::NONE);
            assert!(account.effective_catalog(None).unwrap().iter().all(|entry| entry.model.rates.standard_tariffs.is_empty()));

            let server = Loopback::new().await;
            account.base_url = server.base();
            account.bearer_token = Some(TOKEN.into());
            account.bearer_token_env = None;
            let data = json!({"object":"list","data":[
                {"id": M4, "object":"model","created":1,"owned_by":"minimax","context_window":null,"max_output_tokens":null},
                {"id": M3, "object":"model","created":2,"owned_by":"minimax","supports_reasoning":true}
            ]}).to_string();
            let query = ModelCatalogQuery::for_account(&account).unwrap();
            let (result, _) = tokio::join!(query.execute(None), server.reply("GET /prefix/v1/models", 200, "application/json", &data));
            let ModelCatalogQueryResult::Updated { mut models, .. } = result.unwrap() else { panic!("expected online directory update") };
            for model in &mut models {
                model.observation.as_mut().unwrap().commit(1);
            }
            account.set_model_catalog_overlay(models).unwrap();
            let effective = account.effective_catalog(None).unwrap();
            assert_eq!(effective.len(), 3);
            let m4 = &effective.iter().find(|entry| entry.model.spec.metadata.model_id == M4).unwrap().model;
            assert_eq!(m4.spec.metadata.context_window, Some(1_000_000));
            assert_eq!(m4.spec.max_output_tokens, Some(262_144));
            assert!(m4.spec.capabilities.supports_input_modality(ModelModality::Video));
            assert!(m4.rates.standard_tariffs.is_empty());
            let old = &effective.iter().find(|entry| entry.model.spec.metadata.model_id == M3).unwrap().model;
            assert!(!old.spec.capabilities.reasoning);
            assert!(!old.spec.capabilities.supports_input_modality(ModelModality::Video));
            assert!(old.rates.standard_tariffs.is_empty());

            account.base_url = official_base.into();
            let restored = account.effective_catalog(None).unwrap();
            let m4 = &restored.iter().find(|entry| entry.model.spec.metadata.model_id == M4).unwrap().model;
            assert_eq!(
                m4.rates.standard_tariffs,
                bundled.iter().find(|entry| entry.model.spec.metadata.model_id == M4).unwrap().model.rates.standard_tariffs
            );
        }
    }).await.unwrap();
}

#[tokio::test]
async fn summary_replays_reasoning_and_tool_history_without_enabling_tools() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let server = Loopback::new().await;
        let mut endpoint = pl_model::protocol::providers::minimax::Region::Global.endpoint();
        endpoint.base_url = server.base();
        endpoint.bearer_token = Some(TOKEN.into());
        endpoint.service_capabilities.files = FileUploadCapability::NONE;
        let model = pl_model_openai_minimax::models::models(pl_model::protocol::providers::minimax::Region::Global).remove(0);
        let client = new_with_account_id("test-account", endpoint, model).unwrap();
        let prompt = user(MessageContent::text("Get the local fixture value."));
        let tools = || vec![ToolSpec::Function {
            name: "lookup".into(), description: "Gets a fixture value".into(),
            input_schema: json!({"type":"object","properties":{"x":{"type":"integer"}}}),
            allowed_callers: Vec::new(), output_schema: None
        }];
        let first_request = CompletionRequest::builder().messages(vec![prompt.clone()])
            .tools(tools()).max_tokens(262_144).build();
        let first_frames = [
            json!({"id":"first","model":M4,"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"Check "}}]}),
            json!({"id":"first","model":M4,"choices":[{"index":0,"delta":{"reasoning_content":"fixture.","tool_calls":[{"index":0,"id":"minimax-call-1","type":"function","function":{"name":"lookup","arguments":"{\"x\":"}}]}}]}),
            json!({"id":"first","model":M4,"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]},"finish_reason":"tool_calls"}]}),
            json!({"id":"first","model":M4,"choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":200,"total_tokens":1200,"prompt_tokens_details":{"cached_tokens":800}}}),
        ];
        let session = ModelInvocationContext::new(Default::default());
        let (first, wire) = tokio::join!(client.complete(first_request, session), server.chat(&first_frames));
        let first = first.unwrap();
        assert_eq!(wire["max_completion_tokens"], 262_144);
        assert_eq!(wire["reasoning_effort"], "max");
        assert_eq!(wire["stream"], true);
        assert_eq!(wire["stream_options"]["include_usage"], true);
        assert_eq!(wire["tools"][0]["function"]["name"], "lookup");
        for key in ["max_tokens", "prompt_cache_key", "tool_choice", "parallel_tool_calls", "tool_stream"] {
            assert!(wire.get(key).is_none(), "{key}");
        }
        assert_eq!(first.reasoning_content.as_deref(), Some("Check fixture."));
        assert_eq!(first.tool_calls.len(), 1);
        assert_eq!(first.tool_calls[0].id, "minimax-call-1");
        assert_eq!(first.tool_calls[0].payload_text(), "{\"x\":1}");
        assert!(first.usage_is_terminal);
        assert_eq!(first.accounting.usage.input_tokens, Some(1000));
        assert_eq!(first.accounting.usage.cache_read_tokens, Some(800));
        assert_eq!(first.accounting.usage.cache_write_tokens, None);
        let CostValue::Known { amount, .. } = &first.accounting.costs.standard.value else {
            panic!("expected priced standard usage");
        };
        assert_eq!(amount.currency.as_str(), "USD");
        assert_eq!(amount.amount, parse_decimal("0.00082").unwrap());
        assert!(matches!(first.accounting.costs.actual.value, CostValue::Unknown { .. }));

        let mut input = vec![prompt.into()];
        input.extend(first.replay.as_ref().unwrap().semantic_input(&first).unwrap());
        let call = first.tool_calls[0].history_record();
        let mut output = user(MessageContent::text("7"));
        output.role = MessageRole::Tool;
        output.tool_result = Some(ToolResultRecord {
            item_id: call.item_id.clone(), call_id: call.call_id, name: call.name, kind: call.kind, data: None,
        });
        input.push(output.into());
        let second_request = CompletionRequest::builder().input(input).tools(tools())
            .reasoning(Some(ReasoningConfig { effort: Some("low".into()), summary: None })).build();
        let second_frames = [
            json!({"id":"second","model":M4,"choices":[{"index":0,"delta":{"content":"Value: 7"},"finish_reason":"stop"}]}),
        ];
        let summary_request = TextSummaryRequest {
            instructions: "Summarize recorded facts",
            prefix: second_request,
            requirement: "Keep the fixture value",
            max_output_tokens: None,
            empty_summary_error: "empty summary",
        };
        let (summary, wire) = tokio::try_join!(
            client.summarize(summary_request, ModelInvocationContext::new(Default::default())),
            async { Ok(server.chat(&second_frames).await) },
        ).unwrap();
        assert_eq!(summary.text, "Value: 7");
        assert!(wire.get("tools").is_none());
        assert!(wire.get("tool_choice").is_none());
        assert_eq!(wire["reasoning_effort"], "low");
        assert_eq!(wire["messages"][1]["reasoning_content"], "Check fixture.");
        assert_eq!(wire["messages"][1]["tool_calls"][0]["id"], "minimax-call-1");
        assert_eq!(wire["messages"][1]["tool_calls"][0]["function"]["arguments"], "{\"x\":1}");
        assert_eq!(wire["messages"][2], json!({"role":"tool","tool_call_id":"minimax-call-1","content":"7"}));
        assert_eq!(wire["messages"][3], json!({"role":"user","content":"Summarize recorded facts\n\nKeep the fixture value"}));
    }).await.unwrap();
}

#[tokio::test]
async fn gateway_sends_inline_video_and_remote_image_but_never_calls_hosted_upload() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let server = Loopback::new().await;
        let registry = builtin_account_catalog().unwrap();
        let mut account = registry.templates.into_iter().find(|entry| entry.id.as_str() == "minimax").unwrap().account;
        account.base_url = server.base();
        account.bearer_token_env = None;
        account.bearer_token = Some(TOKEN.into());
        let model = account.effective_catalog(None).unwrap().into_iter().find(|entry| entry.model.spec.metadata.model_id == M4).unwrap().model;
        let endpoint = account.to_endpoint().unwrap();
        let mut forged = endpoint.clone();
        forged.service_capabilities.files = FileUploadCapability::from_static("minimax");
        assert!(new_with_account_id("gateway", forged, model.clone()).is_err());
        let runtime = new_with_account_id("gateway", endpoint, model).unwrap();

        let attachments = vec![
            AttachmentInput { attachment_id:"local-video".into(), modality: AttachmentModality::Video, media_type:"video/mp4".into(),
                filename: Some("demo.mp4".into()), source: AttachmentSource::Bytes { bytes: b"abc".as_slice().into() } },
            AttachmentInput { attachment_id:"image".into(), modality: AttachmentModality::Image, media_type:"image/webp".into(),
                filename: None, source: AttachmentSource::Url { url: "https://example.com/photo.webp".into() } },
        ];
        let content = MessageContent::new(attachments.iter().map(|attachment| ContentPart::Attachment {
            attachment_id: attachment.attachment_id.clone(), modality: attachment.modality,
            media_type: attachment.media_type.clone(), filename: attachment.filename.clone(),
        }).collect());
        let request = CompletionRequest::builder().messages(vec![user(content)]).attachments(attachments).build();
        let frames = [json!({"id":"gateway","model":M4,"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]})];
        let (result, body) = tokio::join!(
            runtime.complete(request, ModelInvocationContext::new(Default::default())),
            server.chat(&frames),
        );
        assert_eq!(result.unwrap().content.as_deref(), Some("ok"));
        assert_eq!(body["messages"][0]["content"], json!([
            {"type":"video_url","video_url":{"url":"data:video/mp4;base64,YWJj"}},
            {"type":"image_url","image_url":{"url":"https://example.com/photo.webp"}},
        ]));
    }).await.unwrap();
}

#[tokio::test]
async fn explicit_minimax_business_error_survives_generic_http_status_and_sse() {
    use pl_protocol::{ProviderFailureKind, RetryDisposition};
    tokio::time::timeout(Duration::from_secs(10), async {
        let server = Loopback::new().await;
        let mut endpoint = pl_model::protocol::providers::minimax::Region::Global.endpoint();
        endpoint.base_url = server.base();
        endpoint.bearer_token = Some(TOKEN.into());
        endpoint.service_capabilities.files = FileUploadCapability::NONE;
        let model = pl_model_openai_minimax::models::models(
            pl_model::protocol::providers::minimax::Region::Global,
        )
        .remove(0);
        let client = new_with_account_id("error-fixture", endpoint, model).unwrap();
        for (http, mime, body) in [
            (
                429,
                "application/json",
                r#"{"error":{"code":"unknown_gateway_code","type":"1008","message":"balance"}}"#,
            ),
            (
                200,
                "text/event-stream",
                "data: {\"base_resp\":{\"status_code\":1008,\"status_msg\":\"balance\"}}\n\n",
            ),
        ] {
            let request = CompletionRequest::builder()
                .messages(vec![user(MessageContent::text("fixture"))])
                .build();
            let (result, _) = tokio::join!(
                client.complete(request, ModelInvocationContext::new(Default::default())),
                server.reply("POST /prefix/v1/chat/completions", http, mime, body),
            );
            let failure = result.unwrap_err();
            let provider = failure.source.provider_failure_ref().unwrap();
            assert_eq!(provider.kind, ProviderFailureKind::Quota);
            assert_eq!(provider.retry, RetryDisposition::Permanent);
            if http == 429 {
                assert_eq!(provider.code.as_deref(), Some("unknown_gateway_code"));
                assert_eq!(provider.error_type.as_deref(), Some("1008"));
            } else {
                assert_eq!(provider.code.as_deref(), Some("1008"));
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn account_endpoint_enforces_template_policy_on_effective_model_header() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let server = Loopback::new().await;
        let catalog = builtin_account_catalog().unwrap();
        for (template_id, account_key, wrong_model_key, same_kind_override) in [
            ("minimax", "sk-api-account-fixture", "sk-cp-DO-NOT-PRINT", "sk-api-model-fixture"),
            ("minimax-cn-m-plan", "sk-cp-account-fixture", "sk-api-DO-NOT-PRINT", "sk-cp-model-fixture"),
        ] {
            let mut account = catalog.templates.iter().find(|entry| entry.id.as_str() == template_id).unwrap().account.clone();
            account.base_url = server.base();
            account.bearer_token_env = None;
            account.bearer_token = Some(account_key.into());
            let model = account.effective_catalog(None).unwrap().into_iter()
                .find(|entry| entry.model.spec.metadata.model_id == M4).unwrap().model;
            let request = || CompletionRequest::builder()
                .messages(vec![user(MessageContent::text("fixture"))]).build();
            for (sent, accepted) in [
                (wrong_model_key, false), (same_kind_override, true), (TOKEN, true),
            ] {
                let mut model = model.clone();
                model.spec.binding.request.headers.insert("aUtHoRiZaTiOn".into(), format!("Bearer {sent}"));
                let runtime = new_with_account_id("split-account", account.to_endpoint().unwrap(), model).unwrap();
                let call = runtime.complete(request(), ModelInvocationContext::new(Default::default()));
                if accepted {
                    let frames = [json!({"id":"accepted","model":M4,"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]})];
                    let (result, _) = tokio::join!(call, server.chat_with_token(&frames, sent));
                    assert_eq!(result.unwrap().content.as_deref(), Some("ok"));
                } else {
                    let failure = tokio::select! {
                        result = call => result.unwrap_err(),
                        incoming = server.0.accept() => panic!("wrong template credential opened a connection: {incoming:?}"),
                    };
                    assert_wrong_key(*failure.source);
                }
            }
        }
    }).await.unwrap();
}

#[tokio::test]
async fn adaptive_controls_and_message_overrides_fail_before_any_upload() {
    use pl_model_wire::{
        files::{
            FileUploadService, MediaDelivery, NativeFileIo, ProtocolFiles, UploadedFile, WirePart,
            attachment_delivery::BoundMethods, bind_media,
        },
        model::{CatalogModel, MediaRepresentation, MediaWireFormat},
        protocol::ProtocolEndpoint,
        wire_codec::EncodeHttpRequestInput,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    static UPLOADS: AtomicUsize = AtomicUsize::new(0);
    static FIXTURE: FileUploadService = FileUploadService {
        id: FileUploadCapability::from_static("test-upload"),
        cache_revision: "fixture",
        upload: |_| {
            Box::pin(async {
                UPLOADS.fetch_add(1, Ordering::SeqCst);
                Ok(Some(UploadedFile {
                    id: "123".into(),
                    expires_at: i64::MAX,
                }))
            })
        },
    };

    #[derive(Debug)]
    struct UploadFiles;
    impl ProtocolFiles for UploadFiles {
        fn bind(
            &self,
            endpoint: &ProtocolEndpoint,
            model: &CatalogModel,
        ) -> pl_model::Result<BoundMethods<NativeFileIo, WirePart>> {
            bind_media(
                endpoint,
                model,
                |wire, format, input, tool, delivery| match delivery {
                    MediaDelivery::ProviderFile(id) => {
                        // The synthetic receiver expects a normal video URL; production mm_file
                        // isolation remains enabled and is separately exercised with official binding.
                        let url = format!("https://example.invalid/video/{id}");
                        pl_model_openai_wire::files::format_part(
                            wire,
                            format,
                            input,
                            tool,
                            MediaDelivery::RemoteUrl(&url),
                        )
                    }
                    other => {
                        pl_model_openai_wire::files::format_part(wire, format, input, tool, other)
                    }
                },
                |wire, representation| {
                    wire == MediaWireFormat::ChatVideoUrl
                        && representation == MediaRepresentation::ProviderFile
                },
                Some((&FIXTURE, |_| "video_understanding")),
            )
        }
    }

    tokio::time::timeout(Duration::from_secs(10), async {
        let server = Loopback::new().await;
        let adapter = &pl_model_openai_minimax::adapter::ADAPTER;
        let mut endpoint = Region::Global.endpoint();
        endpoint.base_url = server.base();
        endpoint.bearer_token = Some(TOKEN.into());
        endpoint.service_capabilities.files = FIXTURE.id.clone();
        let media_request = || {
            let attachment = AttachmentInput {
                attachment_id: "video".into(), modality: AttachmentModality::Video,
                media_type: "video/mp4".into(), filename: Some("demo.mp4".into()),
                source: AttachmentSource::Bytes { bytes: b"video-fixture".as_slice().into() },
            };
            let content = MessageContent::new(vec![ContentPart::Attachment {
                attachment_id: attachment.attachment_id.clone(), modality: attachment.modality,
                media_type: attachment.media_type.clone(), filename: attachment.filename.clone(),
            }]);
            CompletionRequest::builder().messages(vec![user(content)]).attachments(vec![attachment]).build()
        };
        let model = pl_model_openai_minimax::models::models(Region::Global).remove(0);
        let client = pl_model::runtime::ModelRuntime::bind_with_files(
            "untrusted-media", endpoint.clone(), model, adapter.codec, adapter.error_policy, &UploadFiles,
        ).unwrap();
        for (label, part) in [
            ("file", json!({"type":"file_url","file_url":{"url":"https://outside.invalid/file.pdf"}})),
            ("original URL", json!({"type":"video_url","video_url":{"url":"https://outside.invalid/clip.mp4"}})),
            ("forged provider reference", json!({"type":"video_url","video_url":{"url":"mm_file://123"}})),
        ] {
            for with_local_snapshot in [false, true] {
                let mut supplied = if with_local_snapshot {
                    media_request()
                } else {
                    CompletionRequest::builder().messages(vec![user(MessageContent::text("ordinary text"))]).build()
                };
                supplied.wire_parts.insert((0, 0), WirePart::new(
                    0, pl_model::protocol::WireApi::ChatCompletions,
                    part.as_object().unwrap().clone(),
                ).with_provider_file_id("123"));
                let error = tokio::select! {
                    result = client.complete(supplied.clone(), ModelInvocationContext::new(Default::default())) => result.unwrap_err(),
                    incoming = server.0.accept() => panic!("caller-supplied {label} opened an HTTP connection: {incoming:?}"),
                };
                assert_eq!(error.source.provider_failure_ref().unwrap().kind, pl_protocol::ProviderFailureKind::InvalidRequest);
                assert!(error.source.to_string().contains("caller-supplied wire parts"), "{label}: {error}");
                assert!(client.prepare_request(supplied).is_err(), "{label}: public preparation accepted injected media");
                assert_eq!(UPLOADS.load(Ordering::SeqCst), 0, "{label} reached upload");
            }
        }
        for mut model in pl_model_openai_minimax::models::models(Region::Global) {
            for (key, value) in [
                ("thinking", json!({"type":"disabled"})),
                ("reasoning_effort", json!("none")),
                ("reasoning_split", json!(false)),
                ("messages", json!([{"role":"user","content":[{"type":"video_url","video_url":{"url":"mm_file://123"}}]}])),
            ] {
                model.spec.binding.request.body.insert(key.into(), value);
                let client = pl_model::runtime::ModelRuntime::bind_with_files(
                    "adaptive-only", endpoint.clone(), model.clone(), adapter.codec, adapter.error_policy, &UploadFiles,
                ).unwrap();
                let error = tokio::select! {
                    result = client.complete(media_request(), ModelInvocationContext::new(Default::default())) => result.unwrap_err(),
                    incoming = server.0.accept() => panic!("invalid {key} opened an HTTP connection: {incoming:?}"),
                };
                assert_eq!(error.source.provider_failure_ref().unwrap().kind, pl_protocol::ProviderFailureKind::InvalidRequest, "{key}");
                assert_eq!(UPLOADS.load(Ordering::SeqCst), 0, "invalid {key} must have no upload side effect");

                // The public codec also rejects a raw replacement on an official endpoint,
                // where past URL checks alone could not distinguish its provenance.
                let official = Region::Global.endpoint();
                let text = CompletionRequest::builder().messages(vec![user(MessageContent::text("fixture"))]).build();
                assert!(adapter.codec.prepare_attempt(EncodeHttpRequestInput {
                    endpoint: &official, model: &model.spec, request: &text,
                    prompt_cache_key: None, compaction_body: None, is_compaction: false,
                }).map(|attempt|attempt.request).is_err(), "{key}");
                model.spec.binding.request.body.remove(key);
            }
        }
        let model = pl_model_openai_minimax::models::models(Region::Global).remove(0);
        let official = Region::Global.endpoint();
        let mut parameter_override = model.clone();
        let effort = parameter_override.spec.parameters.iter_mut().find(|p| p.name == "effort").unwrap();
        effort.wire.get_mut("low").unwrap().remove.push(".messages".into());
        let mut planned = media_request();
        planned.reasoning = Some(ReasoningConfig { effort: Some("low".into()), summary: None });
        assert!(adapter.codec.preflight(&official, &parameter_override.spec, &planned).is_err());
        let prepared_part = || WirePart::new(
            0, pl_model::protocol::WireApi::ChatCompletions,
            json!({"type":"video_url","video_url":{"url":"mm_file://123"}}).as_object().unwrap().clone(),
        );
        for (part, accepted) in [(prepared_part(), false), (prepared_part().with_provider_file_id("123"), true)] {
            planned.wire_parts.insert((0, 0), part);
            // A static codec fixture only checks the wire shape; caller-crafted tags
            // cannot vouch for provenance, even on the official binding.
            assert!(adapter.codec.preflight(&official, &model.spec, &planned).is_err());
            let encoded = adapter.codec.prepare_attempt(EncodeHttpRequestInput {
                endpoint: &official, model: &model.spec, request: &planned,
                prompt_cache_key: None, compaction_body: None, is_compaction: false,
            }).map(|attempt|attempt.request);
            assert_eq!(encoded.is_ok(), accepted);
        }
        assert!(adapter.codec.prepare_attempt(EncodeHttpRequestInput {
            endpoint: &official, model: &parameter_override.spec, request: &planned,
            prompt_cache_key: None, compaction_body: None, is_compaction: false,
        }).map(|attempt|attempt.request).is_err());

        let model = pl_model_openai_minimax::models::models(Region::Global).remove(0);
        let client = pl_model::runtime::ModelRuntime::bind_with_files(
            "adaptive-only", endpoint, model, adapter.codec, adapter.error_policy, &UploadFiles,
        ).unwrap();
        let frames = [json!({"id":"valid","model":M4,"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]})];
        let session = ModelInvocationContext::new(Default::default());
        let (result, body) = tokio::join!(
            client.complete(media_request(), session.clone()),
            server.chat(&frames),
        );
        assert_eq!(result.unwrap().content.as_deref(), Some("ok"));
        assert_eq!(body["messages"][0]["content"][0]["video_url"]["url"], "https://example.invalid/video/123");
        assert_eq!(UPLOADS.load(Ordering::SeqCst), 1, "the positive path actually selected upload");

        // Historical input carries the original typed attachment and immutable local
        // bytes, not the previous ChatWirePart. The last user message makes the video replay.
        let mut replay = media_request();
        replay.input.push(user(MessageContent::text("Read that video again")).into());
        let (result, replay_body) = tokio::join!(
            client.complete(replay, session),
            server.chat(&frames),
        );
        assert_eq!(result.unwrap().content.as_deref(), Some("ok"));
        assert_eq!(replay_body["messages"][0]["content"], body["messages"][0]["content"]);
        assert_eq!(replay_body["messages"][1]["content"], "Read that video again");
        assert_eq!(UPLOADS.load(Ordering::SeqCst), 1, "replay reused the account's live prepared reference");
    }).await.unwrap();
}
