use super::*;
use crate::{
    binding::tests::context,
    context::OpaquePayload,
    model::ModelToolDeclaration,
    tool::opaque::{ToolCatalogEntry, ToolExposure},
};
use pl_agent_tool::ToolDefinition;
use serde_json::json;
use std::sync::Arc;

#[test]
fn ordinary_report_has_no_review_authority_or_product_question_reservation() {
    assert!(
        pl_agent_tool::typed::decode_json::<finish_turn::FinishTurnInput>(
            r#"{"message":"done","review":null}"#
        )
        .is_err()
    );
    assert!(finish_turn::report_output(" \n ".into()).is_err());
    assert_eq!(
        finish_turn::report_output("  exact report\n".into())
            .unwrap()
            .data(),
        Some(&json!("  exact report\n"))
    );
    let questions: request_user_input::AskUserInput = pl_agent_tool::typed::decode_json(
        r#"{"questions":[{"id":"plan_confirmation","header":"Confirm","question":"Proceed?","options":null}]}"#,
    ).unwrap();
    assert_eq!(
        questions.into_questions().unwrap()[0].id,
        "plan_confirmation"
    );
}

#[test]
fn discovery_search_does_not_reveal_and_selection_keeps_stable_identity_and_schema() {
    use discover_tools::{DiscoveryInput, describe_tool, discover};
    let definition = ToolDefinition::json(
        "lookup",
        "Look up a value",
        json!({
            "type":"object","properties":{"value":{"type":"string"}},"required":["value"]
        }),
    )
    .unwrap()
    .with_output_schema(json!({"type":"integer"}))
    .unwrap();
    let catalog = vec![ToolCatalogEntry {
        declaration: Arc::new(ModelToolDeclaration {
            tool_id: "stable.lookup".into(),
            definition,
            allow_programmatic: false,
            presentation_contract: None,
        }),
        exposure: ToolExposure::Dual { parallel: true },
    }];
    let output = discover(
        DiscoveryInput::Search {
            query: "LOOKUP".into(),
        },
        &catalog,
        describe_tool,
    )
    .unwrap();
    assert!(output.revealed_tools().is_empty());
    assert_eq!(
        output.data().unwrap(),
        &json!({
            "candidates":[{"id":"stable.lookup","summary":"Look up a value"}],"truncated":false
        })
    );
    let output = discover(
        DiscoveryInput::Select {
            ids: vec![
                "stable.lookup".into(),
                "missing".into(),
                "stable.lookup".into(),
            ],
        },
        &catalog,
        describe_tool,
    )
    .unwrap();
    assert_eq!(output.revealed_tools(), &["stable.lookup".to_owned()]);
    let data = output.data().unwrap();
    assert_eq!(data["tools"].as_array().unwrap().len(), 1);
    assert_eq!(data["unavailableIds"], json!(["missing"]));
    assert_eq!(data["tools"][0]["id"], "stable.lookup");
    assert_eq!(
        data["tools"][0]["input"]["schema"]["required"],
        json!(["value"])
    );
    assert_eq!(data["tools"][0]["outputSchema"], json!({"type":"integer"}));
    assert_eq!(data["tools"][0]["nestedParallel"], true);
}

#[tokio::test]
async fn cancelled_timer_does_not_report_elapsed() {
    let context = context();
    context.cancellation.cancel();
    let error = sleep::SleepTool
        .execute(sleep::SleepInput { duration_ms: 1 }, context)
        .await
        .unwrap_err();
    assert!(matches!(
        error.source.downcast_ref::<crate::thread::ThreadError>(),
        Some(crate::thread::ThreadError::Cancelled)
    ));
    assert!(!sleep::SleepTool::requests_background(
        &OpaquePayload::new("application/json", 1, r#"{"durationMs":0}"#).unwrap()
    ));
}
