use super::*;
use crate::{
    binding::tests::context,
    model::ModelToolDeclaration,
    tool::{
        ToolControl,
        opaque::{ExecutionMode, ToolCatalogEntry, ToolExposure},
    },
};
use pl_agent_tool::ToolDefinition;
use serde_json::json;
use std::sync::Arc;

#[test]
fn ordinary_report_preserves_text_without_review_or_turn_control() {
    assert!(
        pl_agent_tool::typed::decode_json::<submit_report::SubmitReportInput>(
            r#"{"message":"done","review":null}"#
        )
        .is_err()
    );
    assert!(submit_report::report_output(" \n ".into()).is_err());
    let output = submit_report::report_output("  exact report\n".into()).unwrap();
    assert_eq!(output.data(), Some(&json!("  exact report\n")));
    assert_eq!(output.control(), ToolControl::Continue);
    let questions: request_user_input::AskUserInput = pl_agent_tool::typed::decode_json(
        r#"{"questions":[{"id":"plan_confirmation","header":"Confirm","question":"Proceed?","options":null}]}"#,
    ).unwrap();
    assert_eq!(
        questions.into_questions().unwrap()[0].id,
        "plan_confirmation"
    );
}

#[tokio::test]
async fn discovery_pages_programs_and_rejects_a_cursor_from_another_query() {
    use discover_tools::{DiscoverTools, DiscoveryInput};
    let long_description = format!("{}\n\nComplete details.", "查".repeat(125));
    let tool = |id: &str, name: &str, exposure, execution| {
        let description = if id == "z.lookup" {
            long_description.as_str()
        } else {
            "Look up a value\n\nPass the registered lookup key."
        };
        ToolCatalogEntry {
        instance_id: uuid::Uuid::new_v4(),
        declaration: Arc::new(ModelToolDeclaration {
            tool_id: id.into(),
            definition: ToolDefinition::json(
                name, description,
                json!({"type":"object","properties":{"value":{"type":"string"}},"required":["value"]}),
            ).unwrap().with_output_schema(json!({"type":"integer"})).unwrap(),
            allow_programmatic: false,
            presentation_contract: None,
        }),
        exposure,
        execution,
    }
    };
    let mut context = context();
    context.catalog = Arc::from([
        tool(
            "z.lookup",
            "lookup_z",
            ToolExposure::Program { parallel: false },
            ExecutionMode::Awaited,
        ),
        tool(
            "run_code",
            "run_code",
            ToolExposure::Control,
            ExecutionMode::Spawned,
        ),
        tool(
            "a.lookup",
            "lookup_a",
            ToolExposure::Program { parallel: true },
            ExecutionMode::Spawned,
        ),
    ]);
    let first = DiscoverTools
        .execute(
            DiscoveryInput::List {
                query: None,
                cursor: None,
                limit: Some(1),
            },
            context.clone(),
        )
        .await
        .unwrap();
    assert!(first.revealed_tools().is_empty());
    let first = first.data().unwrap();
    assert_eq!(
        first["tools"],
        json!([{"id":"a.lookup","name":"lookup_a","summary":"Look up a value"}])
    );
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    let second = DiscoverTools
        .execute(
            DiscoveryInput::List {
                query: None,
                cursor: Some(cursor.clone()),
                limit: Some(1),
            },
            context.clone(),
        )
        .await
        .unwrap();
    assert_eq!(second.data().unwrap()["tools"][0]["id"], json!("z.lookup"));
    assert_eq!(
        second.data().unwrap()["tools"][0]["summary"],
        json!(format!("{}…", "查".repeat(119)))
    );
    assert_eq!(second.data().unwrap()["nextCursor"], json!(null));
    let error = DiscoverTools
        .execute(
            DiscoveryInput::List {
                query: Some("LOOKUP".into()),
                cursor: Some(cursor),
                limit: Some(1),
            },
            context.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.control_error_code(), "stale_cursor");

    let details = DiscoverTools
        .execute(
            DiscoveryInput::Details {
                ids: vec![
                    "a.lookup".into(),
                    "run_code".into(),
                    "a.lookup".into(),
                    "z.lookup".into(),
                ],
            },
            context,
        )
        .await
        .unwrap();
    assert!(details.revealed_tools().is_empty());
    let details = details.data().unwrap();
    assert_eq!(details["tools"].as_array().unwrap().len(), 2);
    assert_eq!(details["unavailableIds"], json!(["run_code"]));
    let lookup = &details["tools"][0];
    assert_eq!(lookup["id"], json!("a.lookup"));
    assert_eq!(lookup["input"]["schema"]["required"], json!(["value"]));
    assert_eq!(lookup["outputSchema"], json!({"type":"integer"}));
    assert_eq!(lookup["parallel"], json!(true));
    assert_eq!(lookup["execution"], json!("spawned"));
    assert_eq!(details["tools"][1]["description"], json!(long_description));
}
