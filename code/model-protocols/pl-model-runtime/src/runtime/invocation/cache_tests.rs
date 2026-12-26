use super::*;
use crate::model::CatalogModel;
use crate::model::{ModelParameter, ModelTransportProfile, ParameterWire, WireAssignment};
use crate::protocol::PromptCacheDialect;

use crate::runtime::invocation_context::InvocationPurpose;
use serde_json::json;

fn runner(enabled: bool) -> ModelRuntime {
    let mut endpoint =
        pl_model_openai::endpoint::compatible_endpoint("cache", "http://127.0.0.1:1");
    if !enabled {
        endpoint.service_capabilities.prompt_cache.dialect = PromptCacheDialect::None;
    }
    let mut model = CatalogModel::compatible("cache-model");
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    ModelRuntime::bind_with_files(
        "cache-account",
        endpoint,
        model,
        &pl_model_openai_wire::OPENAI_WIRE_CODEC,
        pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
        &pl_model_openai_wire::files::OpenAiFiles::new(),
    )
    .unwrap()
}

#[test]
fn cache_policy_applies_at_request_preparation() {
    let (prepared, _) = runner(false)
        .prepare_request_body(
            CompletionRequest::builder().build(),
            Some("caller-key"),
            &InvocationPurpose::Completion,
        )
        .unwrap();
    assert!(
        serde_json::Value::Object(prepared.request.body)
            .get("prompt_cache_key")
            .is_none()
    );
}

#[test]
fn cache_key_overrides_are_rejected_before_io() {
    for expected in [None, Some("thread-key")] {
        for value in [json!("shared-key"), json!(null)] {
            let mut fixed = runner(true);
            fixed
                .model
                .spec
                .binding
                .request
                .body
                .insert("prompt_cache_key".into(), value.clone());
            assert!(
                fixed
                    .prepare_request_body(
                        CompletionRequest::builder().build(),
                        expected,
                        &InvocationPurpose::Completion
                    )
                    .is_err(),
                "fixed body: {value}"
            );

            let mut parameter = runner(true);
            parameter.model.spec.parameters = vec![ModelParameter {
                candidate_display_names: Default::default(),
                name: "effort".into(),
                label: None,
                default: None,
                candidates: vec!["low".into()],
                wire: std::collections::BTreeMap::from([(
                    "low".into(),
                    ParameterWire {
                        set: vec![WireAssignment {
                            path: "prompt_cache_key".into(),
                            value,
                        }],
                        remove: vec![],
                    },
                )]),
            }];
            let request = CompletionRequest::builder()
                .reasoning(Some(crate::completion::ReasoningConfig {
                    effort: Some("low".into()),
                    summary: None,
                }))
                .build();
            assert!(
                parameter
                    .prepare_request_body(request, expected, &InvocationPurpose::Completion)
                    .is_err(),
                "parameter wire"
            );
        }
    }
    let mut removed = runner(true);
    removed.model.spec.parameters = vec![ModelParameter {
        candidate_display_names: Default::default(),
        name: "effort".into(),
        label: None,
        default: None,
        candidates: vec!["low".into()],
        wire: std::collections::BTreeMap::from([(
            "low".into(),
            ParameterWire {
                set: vec![],
                remove: vec!["prompt_cache_key".into()],
            },
        )]),
    }];
    let request = CompletionRequest::builder()
        .reasoning(Some(crate::completion::ReasoningConfig {
            effort: Some("low".into()),
            summary: None,
        }))
        .build();
    assert!(
        removed
            .prepare_request_body(request, Some("thread-key"), &InvocationPurpose::Completion)
            .is_err()
    );
}
