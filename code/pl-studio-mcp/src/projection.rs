//! Frozen, transport-only projections of author-owned tool declarations.

use pl_agent_tool::{InputFormat, ToolDefinition, ToolDiagnostic};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{HostError, HostTool, types::PENDING_STATUS};

const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// Registration policy for JSON input; it never depends on a tool's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonInput {
    /// Encode the MCP arguments object directly as the author's JSON input.
    Object,
    /// Unwrap the sole `input` field as the author's arbitrary JSON value.
    Value,
}

/// Original author input recovered from the MCP arguments envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectedInput {
    Json(String),
    Text(String),
}

/// A declaration cannot be projected without changing its schema semantics.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectionError {
    #[error("author input schema must be a JSON object")]
    InvalidInputSchema,
    #[error("author output schema must be a JSON Schema object or boolean")]
    InvalidOutputSchema,
    #[error("embedded schema must use JSON Schema 2020-12")]
    UnsupportedDialect,
    #[error("embedded schema $id must be an absolute URI without a fragment")]
    InvalidSchemaId,
    #[error("embedded schema {0} needs an author-provided absolute base URI")]
    MissingReferenceBase(&'static str),
    #[error("host display metadata conflicts with the author schema")]
    DisplayMetadataCollision,
}

#[derive(Debug, Clone, Copy)]
enum Decode {
    Json(JsonInput),
    Text,
}

/// One prepared declaration and its matching argument decoding strategy.
///
/// This adapter does not validate business input, run grammars, or own execution.
/// Prepare once alongside the callable binding and reuse the frozen projection.
#[derive(Debug, Clone)]
pub struct ToolProjection {
    declaration: HostTool,
    decode: Decode,
    display_summary: bool,
}

impl ToolProjection {
    /// Projects the complete author schema without reconstructing its properties.
    ///
    /// `publish_output_schema` is the registrant's assertion that final results
    /// satisfy the author's output contract. Use [`Self::with_pending_output_schema`]
    /// when the same binding can also return an ordinary pending receipt.
    ///
    /// JSON value envelopes require an explicit author `$schema` of 2020-12.
    /// Missing or different dialects are rejected rather than guessing their
    /// meaning. The author remains responsible for a valid schema document.
    pub fn prepare(
        definition: &ToolDefinition,
        json_input: JsonInput,
        publish_output_schema: bool,
    ) -> Result<Self, ProjectionError> {
        let (input_schema, decode) = match definition.input() {
            InputFormat::JsonSchema(schema) => {
                let schema = schema
                    .as_object()
                    .ok_or(ProjectionError::InvalidInputSchema)?;
                let schema = match json_input {
                    JsonInput::Object => schema.clone(),
                    JsonInput::Value => input_envelope(Value::Object(embedded_resource(schema)?)),
                };
                (schema, Decode::Json(json_input))
            }
            InputFormat::Text | InputFormat::Grammar { .. } => {
                (input_envelope(json!({"type": "string"})), Decode::Text)
            }
        };
        let output_schema = if publish_output_schema {
            definition
                .output_schema()
                .map(output_projection)
                .transpose()?
        } else {
            None
        };
        Ok(Self {
            declaration: HostTool {
                tool_id: format!("anywork_{}", definition.name()),
                description: definition.description().to_owned(),
                input_schema,
                output_schema,
            },
            decode,
            display_summary: false,
        })
    }

    /// Returns the exact frozen MCP declaration paired with this decoder.
    pub fn declaration(&self) -> &HostTool {
        &self.declaration
    }

    /// Allows the display-only string sent by the ACP MCP frontend.
    /// The summary is removed before the original author decodes or authorizes the operation.
    pub fn with_display_summary(mut self) -> Result<Self, ProjectionError> {
        fn insert(object: &mut Map<String, Value>) -> Result<(), ProjectionError> {
            let properties = object
                .entry("properties")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or(ProjectionError::InvalidInputSchema)?;
            if properties.contains_key("toolSummary") {
                return Err(ProjectionError::DisplayMetadataCollision);
            }
            properties.insert(
                "toolSummary".into(),
                json!({"type":"string","description":"Optional display text for the ACP frontend. It does not change execution."}),
            );
            for union in ["oneOf", "anyOf"] {
                if let Some(variants) = object.get_mut(union).and_then(Value::as_array_mut) {
                    for variant in variants.iter_mut().filter_map(Value::as_object_mut) {
                        insert(variant)?;
                    }
                }
            }
            Ok(())
        }
        insert(&mut self.declaration.input_schema)?;
        self.display_summary = true;
        Ok(self)
    }

    /// Allows a pending receipt alongside the author result in an existing output schema.
    /// Apply once when freezing a binding that can hand off pending execution.
    pub fn with_pending_output_schema(mut self) -> Self {
        if let Some(schema) = self.declaration.output_schema.as_mut() {
            schema
                .get_mut("anyOf")
                .and_then(Value::as_array_mut)
                .expect("prepared output schema has its result alternatives")
                .push(json!({
                    "type":"object",
                    "properties":{
                        "taskId":{"type":"string","minLength":1},
                        "status":{"const":PENDING_STATUS},
                        "message":{"type":"string"}
                    },
                    "required":["taskId","status","message"],
                    "additionalProperties":false
                }));
        }
        self
    }

    /// Removes only the transport envelope, leaving author validation to the tool.
    ///
    /// Wrapped inputs require exactly one `input` field. Text and grammar input
    /// must be a string and is returned without JSON quoting or normalization.
    pub fn decode(&self, mut arguments: Map<String, Value>) -> Result<ProjectedInput, HostError> {
        if self.display_summary
            && arguments
                .remove("toolSummary")
                .is_some_and(|value| !value.is_string())
        {
            return Err(invalid_input(
                "toolSummary",
                "Expected display text as a string.",
            ));
        }
        match self.decode {
            Decode::Json(JsonInput::Object) => {
                Ok(ProjectedInput::Json(Value::Object(arguments).to_string()))
            }
            Decode::Json(JsonInput::Value) => {
                Ok(ProjectedInput::Json(unwrap_input(arguments)?.to_string()))
            }
            Decode::Text => match unwrap_input(arguments)? {
                Value::String(input) => Ok(ProjectedInput::Text(input)),
                _ => Err(invalid_input(
                    "input",
                    "Expected the tool input as a string.",
                )),
            },
        }
    }
}

fn unwrap_input(mut arguments: Map<String, Value>) -> Result<Value, HostError> {
    let input = arguments
        .remove("input")
        .ok_or_else(|| invalid_input("input", "The required input is missing."))?;
    if let Some(extra) = arguments.keys().next() {
        return Err(invalid_input(
            extra,
            "Unexpected argument in the tool input envelope.",
        ));
    }
    Ok(input)
}

fn invalid_input(path: &str, message: &str) -> HostError {
    let mut diagnostic = ToolDiagnostic::new("invalid_argument", message);
    diagnostic.path = Some(path.into());
    diagnostic.suggestion = Some("Use the declared MCP tool input schema.".into());
    HostError::InvalidToolInput(diagnostic)
}

fn input_envelope(input: Value) -> Map<String, Value> {
    Map::from_iter([
        ("$schema".into(), DIALECT.into()),
        ("type".into(), "object".into()),
        ("properties".into(), json!({"input": input})),
        ("required".into(), json!(["input"])),
        ("additionalProperties".into(), false.into()),
    ])
}

fn output_projection(schema: &Value) -> Result<Map<String, Value>, ProjectionError> {
    let output = match schema {
        Value::Bool(_) => schema.clone(),
        Value::Object(schema) => {
            let mut schema = schema.clone();
            // MCP defaults an unspecified dialect to 2020-12. A resource
            // boundary keeps author-local references rooted in this schema.
            schema.entry("$schema").or_insert_with(|| DIALECT.into());
            Value::Object(embedded_resource(&schema)?)
        }
        _ => return Err(ProjectionError::InvalidOutputSchema),
    };
    let output_type = schema.get("type").and_then(Value::as_str);
    let author = json!({"$ref": "#/$defs/authorOutput"});
    let mut alternatives = match output_type {
        Some("object") => vec![author],
        Some(_) => Vec::new(),
        None => vec![author],
    };
    if output_type != Some("object") {
        alternatives.push(json!({
            "type":"object",
            "properties":{
                "result":{"$ref":"#/$defs/authorOutput","not":{"type":"object"}}
            },
            "required":["result"],
            "additionalProperties":false
        }));
    }
    Ok(Map::from_iter([
        ("$schema".into(), DIALECT.into()),
        ("type".into(), "object".into()),
        ("$defs".into(), json!({"authorOutput": output})),
        ("anyOf".into(), Value::Array(alternatives)),
    ]))
}

fn embedded_resource(schema: &Map<String, Value>) -> Result<Map<String, Value>, ProjectionError> {
    if schema.get("$schema").and_then(Value::as_str) != Some(DIALECT) {
        return Err(ProjectionError::UnsupportedDialect);
    }
    validate_resource_scope(schema, false)?;
    let mut resource = schema.clone();
    // JSON Schema Core 2020-12 §§8.2.1 and 9.3: $id establishes an
    // independently rooted embedded resource. Local $ref values, including #,
    // still resolve against the original schema rather than the MCP envelope.
    resource.entry("$id").or_insert_with(|| {
        // An identifier, not a network endpoint. Hierarchical absolute IDs also
        // preserve local-fragment resolution in consumers using URL joiners.
        Value::String(format!(
            "https://anywork.invalid/tool-schema/{}",
            Uuid::new_v4()
        ))
    });
    Ok(resource)
}

// Classify the resource boundary only; the author remains responsible for a valid schema.
// Identifiers may be non-HTTP URIs (including URNs).
fn absolute_uri(value: &str) -> bool {
    value.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
    })
}

fn validate_resource_scope(
    schema: &Map<String, Value>,
    mut author_base: bool,
) -> Result<(), ProjectionError> {
    if let Some(dialect) = schema.get("$schema")
        && dialect.as_str() != Some(DIALECT)
    {
        return Err(ProjectionError::UnsupportedDialect);
    }
    if let Some(id) = schema.get("$id") {
        let id = id
            .as_str()
            .filter(|id| {
                !id.is_empty()
                    && !id.contains('#')
                    && id.bytes().all(|byte| byte.is_ascii_graphic())
            })
            .ok_or(ProjectionError::InvalidSchemaId)?;
        author_base |= absolute_uri(id);
        if !author_base {
            return Err(ProjectionError::InvalidSchemaId);
        }
    }
    if !author_base {
        for keyword in ["$ref", "$dynamicRef"] {
            if let Some(uri) = schema.get(keyword).and_then(Value::as_str)
                && !uri.is_empty()
                && !uri.starts_with('#')
                && !absolute_uri(uri)
            {
                return Err(ProjectionError::MissingReferenceBase(keyword));
            }
        }
    }
    // Only schema-valued keywords establish scope; const/enum/examples are author data.
    for key in [
        "$defs",
        "definitions",
        "properties",
        "patternProperties",
        "dependentSchemas",
        "dependencies",
    ] {
        if let Some(table) = schema.get(key).and_then(Value::as_object) {
            for child in table.values().filter_map(Value::as_object) {
                validate_resource_scope(child, author_base)?;
            }
        }
    }
    for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(list) = schema.get(key).and_then(Value::as_array) {
            for child in list.iter().filter_map(Value::as_object) {
                validate_resource_scope(child, author_base)?;
            }
        }
    }
    for key in [
        "items",
        "additionalItems",
        "unevaluatedItems",
        "contentSchema",
        "additionalProperties",
        "unevaluatedProperties",
        "contains",
        "propertyNames",
        "not",
        "if",
        "then",
        "else",
    ] {
        if let Some(child) = schema.get(key).and_then(Value::as_object) {
            validate_resource_scope(child, author_base)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_summary_is_declared_and_removed_at_the_transport_boundary() {
        let definition = ToolDefinition::json(
            "read", "Read an original",
            json!({
                "type":"object","properties":{"id":{"type":"string"}},
                "anyOf":[{"type":"object","properties":{"id":{"type":"string"}},"additionalProperties":false}],
                "additionalProperties":false
            }),
        ).unwrap();
        let projection = ToolProjection::prepare(&definition, JsonInput::Object, false)
            .unwrap()
            .with_display_summary()
            .unwrap();
        let schema = &projection.declaration().input_schema;
        assert_eq!(schema["properties"]["toolSummary"]["type"], "string");
        assert_eq!(
            schema["anyOf"][0]["properties"]["toolSummary"]["type"],
            "string"
        );
        let arguments = |summary: Value| {
            Map::from_iter([
                ("id".into(), "original".into()),
                ("toolSummary".into(), summary),
            ])
        };
        assert_eq!(
            projection
                .decode(arguments("A private explanation".into()))
                .unwrap(),
            ProjectedInput::Json(json!({"id":"original"}).to_string())
        );
        assert!(matches!(
            projection.decode(arguments(json!(123))),
            Err(HostError::InvalidToolInput(diagnostic))
                if diagnostic.path.as_deref() == Some("toolSummary")
        ));
    }

    #[test]
    fn output_projection_preserves_author_schema_resource_and_finality() {
        let author = json!({
            "$schema": DIALECT,
            "$id": "https://example.test/answer",
            "$defs": {"answer": {"type": ["string", "null"]}},
            "$ref": "#/$defs/answer"
        });
        let definition = ToolDefinition::json("answer", "answer", json!({"type":"object"}))
            .unwrap()
            .with_output_schema(author.clone())
            .unwrap();
        let projection = ToolProjection::prepare(&definition, JsonInput::Object, true).unwrap();
        let mut expected = json!({
            "$schema": DIALECT,
            "type":"object",
            "$defs":{"authorOutput":author},
            "anyOf":[
                {"$ref":"#/$defs/authorOutput"},
                {
                    "type":"object",
                    "properties":{"result":{"$ref":"#/$defs/authorOutput","not":{"type":"object"}}},
                    "required":["result"],
                    "additionalProperties":false
                }
            ]
        });
        assert_eq!(
            projection.declaration().output_schema.as_ref().unwrap(),
            expected.as_object().unwrap(),
        );
        expected["anyOf"].as_array_mut().unwrap().push(json!({
            "type":"object",
            "properties":{
                "taskId":{"type":"string","minLength":1},
                "status":{"const":"running"},
                "message":{"type":"string"}
            },
            "required":["taskId","status","message"],
            "additionalProperties":false
        }));
        let can_handoff = projection.with_pending_output_schema();
        assert_eq!(
            can_handoff.declaration().output_schema.as_ref().unwrap(),
            expected.as_object().unwrap(),
        );
        let object = output_projection(&json!({"type":"object","required":["answer"]})).unwrap();
        assert_eq!(object["anyOf"], json!([{"$ref":"#/$defs/authorOutput"}]));
        assert_eq!(
            object["$defs"]["authorOutput"]["required"],
            json!(["answer"])
        );
        assert!(
            ToolProjection::prepare(&definition, JsonInput::Object, false)
                .unwrap()
                .with_pending_output_schema()
                .declaration()
                .output_schema
                .is_none()
        );
    }

    #[test]
    fn output_schema_rejects_incompatible_embedded_dialect_and_relative_identity() {
        assert_eq!(
            output_projection(&json!({"$schema":"http://json-schema.org/draft-07/schema#"})),
            Err(ProjectionError::UnsupportedDialect)
        );
        assert_eq!(
            output_projection(&json!({"$id":"relative.json"})),
            Err(ProjectionError::InvalidSchemaId)
        );
        let schema =
            output_projection(&json!({"type":"array", "items":{"type":"integer"}})).unwrap();
        let resource = &schema["$defs"]["authorOutput"];
        assert_eq!(resource["type"], "array");
        assert_eq!(resource["$schema"], DIALECT);
        assert!(
            resource["$id"]
                .as_str()
                .unwrap()
                .starts_with("https://anywork.invalid/")
        );
    }

    #[test]
    fn output_references_keep_author_scope_without_inventing_relative_bases() {
        for keyword in ["$ref", "$dynamicRef"] {
            let schema = json!({"properties":{"answer":{keyword:"other.json#/$defs/value"}}});
            assert_eq!(
                output_projection(&schema),
                Err(ProjectionError::MissingReferenceBase(keyword))
            );
            let mut based = schema.clone();
            based["$id"] = "https://example.test/answer.json".into();
            assert!(output_projection(&based).is_ok());
        }
        let recursive = json!({"$defs":{"child":{"$ref":"#"}},"$ref":"#/$defs/child",
            "const":{"$ref":"not-a-schema.json","$schema":"user data"}});
        let envelope = output_projection(&recursive).unwrap();
        assert_eq!(
            envelope["$defs"]["authorOutput"]["$defs"],
            recursive["$defs"]
        );
        assert_eq!(
            envelope["$defs"]["authorOutput"]["const"],
            recursive["const"]
        );
        assert!(output_projection(&json!({"$id":"urn:example:answer","$ref":"#"})).is_ok());
    }
}
