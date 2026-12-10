//! Fixtures shared by Session, Studio and the real storage owners.

use std::collections::BTreeMap;

use crate::thread_assembler::StudioThreadSpec;

pub(crate) mod storage {
    pub(crate) use crate::studio::storage::thread_writer::storage_fault_tests::{
        close_factory, register_test_thread, save_terminal_report,
        save_terminal_report_with_run_id, spawn_live_projection_for_thread,
    };
    pub(crate) use crate::studio::storage::thread_writer::{HistoryChannel, ThreadStorageSink};
}

/// Test fixtures must serialize old TOML numbers as numbers, not serde_json's
/// private representation of arbitrary-precision JSON numbers.
pub(crate) fn fixture_toml(value: &serde_json::Value) -> anyhow::Result<toml::Value> {
    use anyhow::Context;
    Ok(match value {
        serde_json::Value::Bool(v) => toml::Value::Boolean(*v),
        serde_json::Value::String(v) => toml::Value::String(v.clone()),
        serde_json::Value::Number(v) if v.is_i64() || v.is_u64() => {
            toml::Value::Integer(v.as_i64().context("fixture integer exceeds TOML range")?)
        }
        serde_json::Value::Number(v) => {
            toml::Value::Float(v.as_f64().context("fixture number exceeds TOML range")?)
        }
        serde_json::Value::Array(values) => toml::Value::Array(
            values
                .iter()
                .map(fixture_toml)
                .collect::<anyhow::Result<_>>()?,
        ),
        serde_json::Value::Object(values) => toml::Value::Table(
            values
                .iter()
                .map(|(key, v)| Ok((key.clone(), fixture_toml(v)?)))
                .collect::<anyhow::Result<_>>()?,
        ),
        serde_json::Value::Null => anyhow::bail!("TOML has no null value"),
    })
}

pub(crate) fn acp_observation_json(
    record: &str,
    run: Option<&str>,
    output: u64,
    millis: u64,
) -> String {
    serde_json::json!({
        "recordId": record, "unit":"acpPrompt", "source":"acpTextEstimate", "outcome":"succeeded",
        "completedAt":1_700_000_000_i64, "accountId":"agy", "configuredModel":"gemini",
        "correlation":{"runId":run}, "usage":{"outputTokens":output},
        "timing": pl_studio_statistics::TimingObservation {
            response_millis: Some(millis),
            first_output_source: crate::FirstOutputSource::Unobserved,
            ..Default::default()
        }, "usageStatus":"partial", "evidence":"estimated",
        "costs":pl_studio_statistics::UsageCosts::default()
    })
    .to_string()
}

pub(crate) fn unknown_billing_context(
    account_id: &pl_model::config::AccountId,
    model_id: &str,
) -> pl_model::model::BillingContext {
    use pl_model::model::{BillingContext, BillingPolicy, CanonicalModelId};

    BillingContext {
        account_id: account_id.clone(),
        account_model_id: None,
        model_identity: CanonicalModelId::new("unresolved", model_id).expect("fixture model ID"),
        started_at: 0,
        service_tier: None,
        standard_tariffs: Vec::new(),
        billing_policy: BillingPolicy::Unknown,
    }
}

pub(crate) fn estimated_usd(amount: &str) -> pl_model::model::UsageCosts {
    use pl_model::model::{
        CostAssessment, CostEvidence, CostUnknownReason, CostValue, Currency, Money, UsageCosts,
        parse_decimal,
    };
    UsageCosts {
        standard: CostAssessment {
            value: CostValue::Known {
                amount: Money {
                    currency: Currency::new("USD").unwrap(),
                    amount: parse_decimal(amount).unwrap(),
                },
                evidence: CostEvidence::OfficialTariff,
            },
            tariff_snapshot: None,
            breakdown: None,
        },
        actual: CostAssessment::unknown(CostUnknownReason::UnknownBillingPolicy),
    }
}

/// An explicitly verified standard tariff for requests sent to a loopback
/// provider. It is not installed in the global catalog or inferred from the URL.
pub(crate) fn loopback_billing_context(
    account: &str,
    model: &str,
) -> anyhow::Result<pl_model::model::BillingContext> {
    use pl_model::model::{
        CanonicalModelId, Currency, Decimal, ModelPricing, StandardTariff, TariffSource,
        TariffSourceKind, TokenPriceTier,
    };
    let account = pl_model::config::AccountId::new(account)?;
    let model_identity = CanonicalModelId::new("fixture", model)?;
    let mut context = unknown_billing_context(&account, model);
    context.model_identity = model_identity.clone();
    context.standard_tariffs = vec![StandardTariff {
        reference_only: false,
        requires_cache_write_usage: false,
        model_identity,
        pricing: ModelPricing::rates(
            Currency::new("USD")?,
            vec![TokenPriceTier::flat(
                Decimal::from(2),
                Decimal::from(8),
                Some(Decimal::ONE),
                None,
            )],
        ),
        source: TariffSource {
            kind: TariffSourceKind::Official,
            reference: "https://example.test/prices".into(),
            verified_at: 0,
            service_tier: None,
            version: None,
            effective_from: None,
            effective_until: None,
        },
    }];
    Ok(context)
}

pub(crate) fn archive_test_spec(
    id: String,
    parent_id: Option<String>,
    root: &std::path::Path,
) -> StudioThreadSpec {
    let info = pl_model::model::ModelDefinition::compatible("archive-fixture");
    let account_id = pl_model::config::AccountId::new("archive-fixture").unwrap();
    let route = pl_model::config::ResolvedModelRoute {
        billing_context: unknown_billing_context(&account_id, &info.base.slug),
        role: crate::config::root_agent_route_id(),
        account_id,
        endpoint: pl_model::protocol::providers::openai::compatible_endpoint(
            "archive fixture",
            "http://127.0.0.1:0",
        ),
        context: info.resolve_context(None, pl_model::model::AutoCompactDefaultPolicy::Bundled),
        model: info,
        effort: None,
        service_tier: None,
    };
    let profile = crate::AgentProfileSnapshot {
        profile_id: "fixture".into(),
        display_name: "fixture".into(),
        description: String::new(),
        when_to_use: String::new(),
        system_instructions: String::new(),
        account_id: "archive-fixture".into(),
        model_id: "archive-fixture".into(),
        effort: None,
        source: "fixture".into(),
        revision: "1".into(),
        content_hash: "fixture".into(),
        system: false,
        enabled: true,
        workspace_mode: crate::AgentWorkspaceMode::Directory,
    };
    StudioThreadSpec {
        workspace_usage: None,
        preparation_guard: None,
        agent_controls: Vec::new(),
        execution: any_agent::thread::input::InputDriverOptions {
            max_model_steps: any_agent::thread::ModelStepLimit::Unlimited,
        },
        id,
        parent_id,
        route,
        model: None,
        current: None,
        initial_context: Vec::new(),
        initial_runtime_facts: Vec::new(),
        initial_extensions: BTreeMap::from([(
            crate::studio::model_route::AGENT_PROFILE_EXTENSION.into(),
            crate::studio::model_route::encode_profile(&profile).unwrap(),
        )]),
        tools: Vec::new(),
        resources: any_agent::context::ResourceAccess::new(
            pl_studio_storage::resource_store::FileResourceStore::new(root.join("resources")),
        ),
        capacity: Default::default(),
        history_sink: None,
    }
}

pub(crate) fn bounded_future<Input, F: std::future::Future + Send>(
    name: &str,
    _: impl FnOnce(Input) -> F,
) {
    let bytes = std::mem::size_of::<F>();
    assert!(
        bytes <= 16 * 1024,
        "{name} has {bytes} bytes of inline state"
    );
}
