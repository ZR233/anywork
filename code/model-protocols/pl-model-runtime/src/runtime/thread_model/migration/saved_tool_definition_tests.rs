use super::{ModelError, OpaquePayload, decode_saved_tool_definition};
use pl_agent_tool::InputFormat;
use pl_model_types::model::ModelFailureKind;
use serde_json::{Value, json};

const FORMAT: &str = "pl.model.tool-spec";
const JSON_TOOL: &str = r##"{
    "kind": "function",
    "name": "lookup",
    "description": "Look up an item. ",
    "input_schema": {
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Lookup input",
        "$defs": {"key": {"type": "string", "minLength": 1}},
        "oneOf": [
            {"properties": {"id": {"$ref": "#/$defs/key"}}, "required": ["id"]},
            {"properties": {"name": {"$ref": "#/$defs/key"}}, "required": ["name"]}
        ],
        "x-provider-input": {"example": 9007199254740993}
    },
    "allowed_callers": ["direct", "programmatic"],
    "output_schema": {
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Lookup result",
        "$defs": {"result": {"type": "string"}},
        "anyOf": [{"$ref": "#/$defs/result"}, {"type": "null"}],
        "x-provider-output": {"content": ["string", null]}
    }
}"##;

#[test]
fn preserves_full_saved_json_definition_with_programmatic_eligibility() -> Result<(), ModelError> {
    let payload = OpaquePayload::new(FORMAT, 1, JSON_TOOL).unwrap();
    let (definition, programmatic) = decode_saved_tool_definition(&payload)?;
    let historical: Value = serde_json::from_str(JSON_TOOL).unwrap();

    assert_eq!(definition.name(), "lookup");
    assert_eq!(definition.description(), "Look up an item. ");
    assert_eq!(
        definition.input(),
        &InputFormat::JsonSchema(historical["input_schema"].clone())
    );
    assert_eq!(
        definition.output_schema(),
        Some(&historical["output_schema"])
    );
    assert!(programmatic);
    Ok(())
}

#[test]
fn preserves_saved_text_and_grammar_with_their_calling_eligibility() -> Result<(), ModelError> {
    let text = OpaquePayload::new(
        FORMAT,
        1,
        r#"{"kind":"custom","name":"note","description":"Record text","format":{"type":"text"},
             "output_schema":{"type":"string","x-provider-output":true}}"#,
    )
    .unwrap();
    let (definition, programmatic) = decode_saved_tool_definition(&text)?;
    assert_eq!(definition.name(), "note");
    assert_eq!(definition.description(), "Record text");
    assert_eq!(definition.input(), &InputFormat::Text);
    assert_eq!(
        definition.output_schema(),
        Some(&json!({"type":"string","x-provider-output":true}))
    );
    assert!(!programmatic);

    let grammar = OpaquePayload::new(
        FORMAT,
        1,
        r#"{"kind":"custom","name":"patch","description":"Apply patch",
             "format":{"type":"grammar","syntax":"lark","definition":"start: WORD\n\n"},
             "allowed_callers":["direct","programmatic"],"output_schema":{"type":"boolean"}}"#,
    )
    .unwrap();
    let (definition, programmatic) = decode_saved_tool_definition(&grammar)?;
    assert_eq!(definition.name(), "patch");
    assert_eq!(definition.description(), "Apply patch");
    assert_eq!(
        definition.input(),
        &InputFormat::Grammar {
            syntax: "lark".into(),
            definition: "start: WORD\n\n".into(),
        }
    );
    assert_eq!(definition.output_schema(), Some(&json!({"type":"boolean"})));
    assert!(programmatic);
    Ok(())
}

#[test]
fn rejects_unsupported_saved_tool_formats_and_versions() {
    for (format, version) in [("application/json", 1), (FORMAT, 2)] {
        let payload = OpaquePayload::new(format, version, JSON_TOOL).unwrap();
        let error = decode_saved_tool_definition(&payload).unwrap_err();
        assert_eq!(error.kind, ModelFailureKind::UnsupportedContent);
    }
}

#[test]
fn rejects_malformed_and_hosted_saved_tool_definitions() {
    for (case, content) in [
        ("malformed JSON", "{"),
        ("unknown tool kind", r#"{"kind":"other"}"#),
        (
            "hosted coordinator",
            r#"{"kind":"programmaticToolCalling"}"#,
        ),
        (
            "hosted search",
            r#"{"kind":"webSearch","options":{"dialect":"deepSeek"}}"#,
        ),
        (
            "invalid input schema",
            r#"{"kind":"function","name":"f","description":"","input_schema":true}"#,
        ),
        (
            "invalid output schema",
            r#"{"kind":"custom","name":"t","description":"","format":{"type":"text"},"output_schema":[]}"#,
        ),
        (
            "blank name",
            r#"{"kind":"custom","name":" \t","description":"","format":{"type":"text"}}"#,
        ),
        (
            "blank grammar syntax",
            r#"{"kind":"custom","name":"g","description":"","format":{"type":"grammar","syntax":" ","definition":"start: WORD"}}"#,
        ),
        (
            "blank grammar definition",
            r#"{"kind":"custom","name":"g","description":"","format":{"type":"grammar","syntax":"lark","definition":"\n"}}"#,
        ),
    ] {
        let payload = OpaquePayload::new(FORMAT, 1, content).unwrap();
        let error = decode_saved_tool_definition(&payload).expect_err(case);
        assert_eq!(error.kind, ModelFailureKind::UnsupportedContent, "{case}");
    }
}

#[test]
fn saved_caller_lists_must_have_a_lossless_policy_mapping() {
    let historical: Value = serde_json::from_str(JSON_TOOL).unwrap();
    for callers in [
        json!(["programmatic"]),
        json!(["direct"]),
        json!(["programmatic", "direct"]),
        json!(["direct", "programmatic", "programmatic"]),
        json!(["direct", "unknown"]),
    ] {
        let mut saved = historical.clone();
        saved["allowed_callers"] = callers.clone();
        let payload = OpaquePayload::new(FORMAT, 1, saved.to_string()).unwrap();
        let error = decode_saved_tool_definition(&payload).expect_err(&callers.to_string());
        assert_eq!(error.kind, ModelFailureKind::UnsupportedContent);
    }

    let mut saved = historical;
    saved.as_object_mut().unwrap().remove("output_schema");
    let payload = OpaquePayload::new(FORMAT, 1, saved.to_string()).unwrap();
    let error = decode_saved_tool_definition(&payload).unwrap_err();
    assert_eq!(error.kind, ModelFailureKind::UnsupportedContent);

    saved["allowed_callers"] = json!([]);
    let payload = OpaquePayload::new(FORMAT, 1, saved.to_string()).unwrap();
    let (definition, programmatic) = decode_saved_tool_definition(&payload).unwrap();
    assert_eq!(definition.output_schema(), None);
    assert!(!programmatic);
}
