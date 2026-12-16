//! Program declarations shared by the resident Lua reference and on-demand discovery.
use std::fmt::Write;

use pl_agent_tool::{BindingKind, InputFormat, ToolDefinition};
use serde::Serialize;
use serde_json::{Map, Value};

use super::opaque::{ExecutionMode, ProgramCatalogEntry, ToolDocumentation, ToolExposure};

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelectedTool<'a> {
    id: &'a str,
    name: &'a str,
    description: &'a str,
    call: String,
    parallel: bool,
    execution: ProgramExecution,
    input: LuaInput<'a>,
    output_schema: Option<&'a Map<String, Value>>,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum ProgramExecution {
    Awaited,
    Spawned,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum LuaInput<'a> {
    Json {
        schema: &'a Map<String, Value>,
    },
    Text,
    Grammar {
        syntax: &'a str,
        definition: &'a str,
    },
}

impl<'a> From<&'a ProgramCatalogEntry> for SelectedTool<'a> {
    fn from(entry: &'a ProgramCatalogEntry) -> Self {
        let definition = &entry.declaration.definition;
        let execution = match entry.execution {
            ExecutionMode::Awaited => ProgramExecution::Awaited,
            ExecutionMode::Spawned => ProgramExecution::Spawned,
            ExecutionMode::Inline => unreachable!("discovery details require a Program binding"),
        };
        Self {
            id: &entry.declaration.tool_id,
            name: definition.name(),
            description: definition.description(),
            call: call_form(definition),
            parallel: matches!(entry.exposure, ToolExposure::Program { parallel: true }),
            execution,
            input: match definition.input() {
                InputFormat::JsonSchema(schema) => LuaInput::Json {
                    schema: schema_object(schema),
                },
                InputFormat::Text => LuaInput::Text,
                InputFormat::Grammar { syntax, definition } => {
                    LuaInput::Grammar { syntax, definition }
                }
            },
            output_schema: definition.output_schema().map(schema_object),
        }
    }
}

fn schema_object(schema: &Value) -> &Map<String, Value> {
    schema.as_object().expect("tool schema has an object root")
}

pub const EXTERNAL_MCP_PREFIX: &str = "mcp__";

/// Determines the binding used by both discovery and Lua execution.
pub fn binding_kind(definition: &ToolDefinition) -> BindingKind {
    match definition.input() {
        InputFormat::JsonSchema(_) if definition.name().starts_with(EXTERNAL_MCP_PREFIX) => {
            BindingKind::McpJson
        }
        InputFormat::JsonSchema(_) => BindingKind::JsonValue,
        InputFormat::Text | InputFormat::Grammar { .. } => BindingKind::Text,
    }
}

/// Lua invocation text derived from the same input format as the execution binding.
pub fn call_form(definition: &ToolDefinition) -> String {
    let name = definition.name();
    let mut key = String::with_capacity(name.len() + 2);
    key.push('"');
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '"' | '\\') {
            key.extend(ch.escape_default());
        } else {
            key.push(ch);
        }
    }
    key.push('"');
    match binding_kind(definition) {
        BindingKind::McpJson => format!("mcp.call({key}, json_text)"),
        BindingKind::JsonValue => format!("tools[{key}](args)"),
        BindingKind::Text => format!("tools[{key}](text)"),
    }
}

const BLOCK_BYTES: usize = 768;
const REFERENCE_BYTES: usize = 4096;
const HEADING: &str = "Current resident Lua interfaces (compact). This reference supersedes earlier resident references. Use known valid calls directly. Query details only for missing parameters or constraints.\n";
const OMISSION: &str =
    "Some resident references were omitted for space. Find them with api as needed.\n";

/// Renders bounded hints from the frozen resident declarations. Discovery keeps the full schemas.
pub fn render_resident_reference(catalog: &[ProgramCatalogEntry]) -> Option<String> {
    let mut entries = catalog
        .iter()
        .filter(|entry| entry.documentation == ToolDocumentation::Resident)
        .collect::<Vec<_>>();
    entries.sort_unstable_by_key(|entry| entry.declaration.tool_id.as_str());
    if entries.is_empty() {
        return None;
    }
    let blocks = entries
        .into_iter()
        .map(|entry| {
            let doc = SelectedTool::from(entry);
            let execution = match doc.execution {
                ProgramExecution::Awaited => "awaited",
                ProgramExecution::Spawned => "spawned",
            };
            let call = format!("\nid: {}\ncall: {}\n", doc.id, doc.call);
            let index = format!("{call}For missing parameters, use api with full=true by ID.\n");
            let header = format!(
                "{call}summary: {}\nexecution: {execution}; parallel: {}\n",
                entry.declaration.definition.summary(), doc.parallel
            );
            let (hint, expanded) = match doc.input {
                LuaInput::Json { schema } => (
                    "Complex input; use api with full=true for this ID before using unfamiliar arguments.\n".into(),
                    object_signature(schema, true).map(|signature| format!("args: {signature}\n")),
                ),
                LuaInput::Text => ("input: raw text\n".into(), None),
                LuaInput::Grammar { syntax, definition } => (
                    format!("input: raw {syntax} grammar. Use api with full=true for unfamiliar syntax.\n"),
                    Some(format!("input: raw {syntax} grammar\n{definition}\n")),
                ),
            };
            let mut detailed = format!("{header}{}", expanded.as_ref().unwrap_or(&hint));
            if let Some(schema) = doc.output_schema {
                let output = value_signature(schema)
                    .or_else(|| object_signature(schema, true))
                    .unwrap_or_else(|| "See details for the full result schema.".into());
                writeln!(detailed, "returns: {output}").expect("writing to String");
            }
            let minimal = header + &hint;
            (index, [detailed, minimal])
        })
        .collect::<Vec<_>>();

    let mut text = String::from(HEADING);
    let index_bytes: usize = blocks.iter().map(|(index, _)| index.len()).sum();
    if index_bytes > REFERENCE_BYTES - HEADING.len()
        || blocks.iter().any(|(index, _)| index.len() > BLOCK_BYTES)
    {
        text.push_str(OMISSION);
    }

    // Set aside all the indices that fit before spending any space on details.
    let mut available = REFERENCE_BYTES - text.len();
    let mut selected = Vec::new();
    for (index, upgrades) in blocks {
        if index.len() <= BLOCK_BYTES && index.len() <= available {
            available -= index.len();
            selected.push((index, upgrades));
        }
    }

    for (index, upgrades) in selected {
        let bytes_for_block = available + index.len();
        let block = upgrades
            .into_iter()
            .find(|block| block.len() <= BLOCK_BYTES && block.len() <= bytes_for_block)
            .unwrap_or(index);
        available = bytes_for_block - block.len();
        text.push_str(&block);
    }
    Some(text)
}

/// Keep API hints bounded and use the same type rules as the resident reference.
pub(crate) fn signature(definition: &ToolDefinition) -> Option<String> {
    match definition.input() {
        InputFormat::JsonSchema(schema) => object_signature(schema.as_object()?, false),
        InputFormat::Text => Some("text".into()),
        InputFormat::Grammar { syntax, .. } => Some(format!("raw {syntax} grammar")),
    }
    .filter(|s| s.len() <= BLOCK_BYTES)
}

/// Keep the most relevant hits actionable without expanding every declaration.
pub(crate) fn search_signature(
    definition: &ToolDefinition,
    detailed: bool,
) -> (Option<String>, Option<String>) {
    let returns = detailed
        .then(|| definition.output_schema())
        .flatten()
        .and_then(Value::as_object)
        .and_then(|schema| value_signature(schema).or_else(|| object_signature(schema, false)))
        .filter(|s| s.len() <= BLOCK_BYTES);
    let InputFormat::JsonSchema(input) = definition.input() else {
        return (signature(definition), returns);
    };
    if detailed && let Some(args) = signature(definition) {
        return (Some(args), returns);
    }
    let args = input
        .get("properties")
        .and_then(Value::as_object)
        .map(|fields| {
            let required = input.get("required").and_then(Value::as_array);
            // Keep brief and typed signatures stable with or without serde_json/preserve_order.
            let mut keys = fields.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            let names = keys
                .into_iter()
                .map(|name| {
                    if required.is_some_and(|keys| keys.iter().any(|key| key == name)) {
                        name.clone()
                    } else {
                        format!("{name}?")
                    }
                })
                .collect::<Vec<_>>();
            format!("({})", names.join(", "))
        })
        .filter(|s| s.len() <= BLOCK_BYTES);
    (args, returns)
}

fn object_signature(schema: &Map<String, Value>, descriptions: bool) -> Option<String> {
    if schema.get("type")?.as_str()? != "object"
        || !schema.keys().all(|key| {
            matches!(
                key.as_str(),
                "type"
                    | "title"
                    | "description"
                    | "$schema"
                    | "$defs"
                    | "properties"
                    | "required"
                    | "additionalProperties"
            )
        })
    {
        return None;
    }
    let empty = Map::new();
    let properties = match schema.get("properties") {
        Some(value) => value.as_object()?,
        None => &empty,
    };
    let required = match schema.get("required") {
        Some(value) => value.as_array()?.as_slice(),
        None => &[],
    };
    if required
        .iter()
        .any(|key| !key.as_str().is_some_and(|key| properties.contains_key(key)))
    {
        return None;
    }
    let shape = match schema.get("additionalProperties") {
        Some(Value::Bool(false)) => "closed",
        Some(Value::Bool(true)) | None => "open",
        _ => return None,
    };
    let mut sorted = properties.iter().collect::<Vec<_>>();
    sorted.sort_unstable_by_key(|(key, _)| key.as_str());
    let fields = sorted
        .into_iter()
        .map(|(name, value)| {
            let field = value.as_object()?;
            // Resolve only direct local scalar definitions. Nested and recursive schemas
            // keep the full declaration as the single source of constraints.
            let shape = match field.get("$ref") {
                Some(reference)
                    if field
                        .keys()
                        .all(|k| matches!(k.as_str(), "$ref" | "title" | "description")) =>
                {
                    let key = reference.as_str()?.strip_prefix("#/$defs/")?;
                    if key.contains(['/', '~']) {
                        return None;
                    }
                    schema.get("$defs")?.get(key)?.as_object()?
                }
                Some(_) => return None,
                None => field,
            };
            let signature = value_signature(shape)?;
            let optional = if required.iter().any(|item| item.as_str() == Some(name)) {
                ""
            } else {
                "?"
            };
            let name = if name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            {
                name.clone()
            } else {
                Value::String(name.clone()).to_string()
            };
            let description = field
                .get("description")
                .filter(|_| descriptions)
                .and_then(Value::as_str)
                .unwrap_or_default();
            let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
            let annotation = if description.is_empty() {
                String::new()
            } else {
                format!(" ({description})")
            };
            Some(format!("{name}{optional}: {signature}{annotation}"))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(format!("{{{}}} ({shape})", fields.join(", ")))
}

fn value_signature(schema: &Map<String, Value>) -> Option<String> {
    if !schema.keys().all(|key| {
        matches!(
            key.as_str(),
            "type"
                | "title"
                | "description"
                | "$schema"
                | "items"
                | "enum"
                | "const"
                | "anyOf"
                | "oneOf"
                | "default"
                | "minimum"
                | "maximum"
                | "minLength"
                | "maxLength"
                | "format"
        )
    }) {
        return None;
    }
    let mut result = match (schema.get("type"), schema.get("anyOf"), schema.get("oneOf")) {
        (Some(Value::String(kind)), None, None) if kind == "array" => {
            let item = schema.get("items")?.as_object()?;
            if item.contains_key("items") {
                return None;
            }
            format!("array<{}>", value_signature(item)?)
        }
        (Some(Value::String(kind)), None, None) if primitive(kind) => kind.to_owned(),
        (Some(Value::Array(types)), None, None) => {
            let [left, right] = types.as_slice() else {
                return None;
            };
            let kind = match (left.as_str()?, right.as_str()?) {
                ("null", kind) | (kind, "null") if kind != "null" => kind,
                _ => return None,
            };
            if !primitive(kind) {
                return None;
            }
            format!("{kind} | null")
        }
        (None, Some(branches), None) | (None, None, Some(branches)) => {
            let [left, right] = branches.as_array()?.as_slice() else {
                return None;
            };
            let (base, null) = if left.get("type")?.as_str()? == "null" {
                (right, left)
            } else {
                (left, right)
            };
            let base = base.as_object()?;
            if !primitive(base.get("type")?.as_str()?)
                || base["type"] == "null"
                || null.as_object()?.len() != 1
                || null["type"] != "null"
            {
                return None;
            }
            format!("{} | null", value_signature(base)?)
        }
        (None, None, None) if schema.contains_key("enum") || schema.contains_key("const") => {
            String::new()
        }
        _ => return None,
    };
    if schema.contains_key("items") && schema.get("type")?.as_str() != Some("array") {
        return None;
    }
    for key in [
        "enum",
        "const",
        "default",
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
        "format",
    ] {
        if let Some(value) = schema.get(key) {
            let scalar = |value: &Value| !(value.is_array() || value.is_object());
            if key == "enum" {
                if !value.as_array()?.iter().all(scalar) {
                    return None;
                }
            } else if !scalar(value) {
                return None;
            }
            if !result.is_empty() {
                result.push(' ');
            }
            write!(result, "{key}={value}").expect("writing to String");
        }
    }
    Some(result)
}

fn primitive(kind: &str) -> bool {
    matches!(kind, "string" | "boolean" | "integer" | "number" | "null")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModelToolDeclaration;
    use serde_json::json;
    use std::sync::Arc;

    fn entry(id: &str, schema: Value) -> ProgramCatalogEntry {
        ProgramCatalogEntry {
            declaration: Arc::new(ModelToolDeclaration {
                tool_id: id.into(),
                definition: ToolDefinition::json(id, "Read a value.", schema).unwrap(),
                allow_programmatic: false,
                presentation_contract: None,
            }),
            execution: ExecutionMode::Awaited,
            exposure: ToolExposure::Program { parallel: true },
            documentation: ToolDocumentation::Resident,
            group: "builtin".into(),
            required_review_report: false,
        }
    }

    #[test]
    fn api_hints_handle_unit_inputs_and_local_enums_without_expanding_arbitrary_refs() {
        let hint = |schema| signature(&entry("probe", schema).declaration.definition);
        let status = json!({"type":"object","additionalProperties":false});
        assert_eq!(hint(status).as_deref(), Some("{} (closed)"));
        let mut query = json!({
            "type":"object", "additionalProperties":false, "required":["operation"],
            "properties":{"operation":{"$ref":"#/$defs/Operation","description":"Full guidance"}},
            "$defs":{"Operation":{"type":"string","enum":["hover","goToDefinition"]}}
        });
        assert_eq!(
            hint(query.clone()).as_deref(),
            Some(r#"{operation: string enum=["hover","goToDefinition"]} (closed)"#)
        );
        query["properties"]["operation"]["pattern"] = json!("hover");
        assert_eq!(hint(query.clone()), None);
        query["properties"]["operation"] = json!({"$ref":"#/$defs/Operation"});
        query["$defs"]["Operation"] = json!({"$ref":"#/$defs/Operation"});
        assert_eq!(hint(query), None);
    }

    #[test]
    fn closed_object_preserves_constraints_and_distinguishes_nullable_from_optional() {
        let tool = entry(
            "probe",
            json!({
                "type": "object",
                "properties": {
                    "items": {"type": "array", "items": {"type": "integer"}},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 8, "default": 4},
                    "mode": {"type": "string", "enum": ["one", "two"], "minLength": 3},
                    "note": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                    "enabled": {"const": true},
                },
                "required": ["mode", "note"],
                "additionalProperties": false
            }),
        );
        let rendered = render_resident_reference(&[tool]).unwrap();
        assert!(rendered.contains(
            r#"args: {enabled?: const=true, items?: array<integer>, limit?: integer default=4 minimum=1 maximum=8, mode: string enum=["one","two"] minLength=3, note: string | null} (closed)"#
        ));
    }

    #[test]
    fn budget_retains_every_hint_in_order_without_splitting_utf8_or_constraints() {
        let mut entries = (0..8)
            .rev()
            .map(|index| {
                entry(
                    &format!("item_{index}"),
                    json!({
                        "type": "object",
                        "properties": {"text": {"type": "string", "const": "界".repeat(175)}},
                    }),
                )
            })
            .collect::<Vec<_>>();
        entries.push(entry(
            "unsupported",
            json!({
                "type": "object", "properties": {"text": {"type": "string", "pattern": "^x$"}},
            }),
        ));
        entries.push(entry("oversized", json!({
            "type": "object", "properties": {"text": {"type": "string", "const": "界".repeat(300)}},
        })));
        let text = render_resident_reference(&entries).unwrap();
        assert!(text.len() <= REFERENCE_BYTES);
        let blocks = text.split("\nid: ").skip(1).collect::<Vec<_>>();
        assert_eq!(blocks.len(), 10);
        assert!(blocks.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(
            blocks
                .iter()
                .all(|block| block.len() + "\nid: ".len() <= BLOCK_BYTES)
        );
        assert!(blocks.iter().any(|block| block.contains(&"界".repeat(175))));
        for block in blocks.iter().filter(|block| !block.contains("args: ")) {
            assert!(block.contains("use api with full=true"));
            assert!(!block.contains('界'));
        }
        assert!(!text.contains("^x$"));
    }

    #[test]
    fn oversized_index_does_not_hide_other_tools_or_change_discovery() {
        use crate::{
            control::api::{ApiInput, discover},
            tool::opaque::ToolCatalogEntry,
        };

        let schema = json!({"type": "object", "properties": {"command": {"type": "string"}}});
        let long_id = "长".repeat(260);
        let oversized = entry(&long_id, schema.clone());
        let mut normal = entry("执行", schema.clone());
        Arc::make_mut(&mut normal.declaration).definition =
            ToolDefinition::json("执行", "读取工作区文件。", schema.clone()).unwrap();

        let reference = render_resident_reference(&[normal, oversized.clone()]).unwrap();
        assert!(reference.contains("id: 执行"));
        assert!(reference.contains("summary: 读取工作区文件。"));
        assert!(reference.contains("omitted"));
        assert!(!reference.contains(&long_id));
        assert!(reference.len() <= REFERENCE_BYTES);

        let result = discover(
            ApiInput {
                full: true,
                ids: Some(vec![long_id.clone()]),
                ..Default::default()
            },
            &[ToolCatalogEntry {
                instance_id: uuid::Uuid::new_v4(),
                document: oversized,
            }],
        )
        .unwrap();
        let tool = &result.data().unwrap()["tools"][0];
        assert_eq!(tool["id"], long_id);
        assert_eq!(tool["input"]["schema"], schema);
    }

    #[test]
    fn overfull_reference_keeps_complete_indices_and_uses_space_for_later_smaller_tools() {
        let schema = json!({"type": "object"});
        let mut entries = (0..10)
            .map(|index| entry(&format!("a{index}_{}", "界".repeat(98)), schema.clone()))
            .collect::<Vec<_>>();
        entries.push(entry("z", schema.clone()));
        let reference = render_resident_reference(&entries).unwrap();
        assert!(reference.contains("omitted"));
        assert!(reference.contains("\nid: z\n"));
        assert!(reference.len() <= REFERENCE_BYTES);
        let blocks = reference.split("\nid: ").skip(1).collect::<Vec<_>>();
        assert!(blocks.len() < entries.len());
        for block in blocks {
            assert!(block.len() + "\nid: ".len() <= BLOCK_BYTES);
            let (id, rest) = block.split_once('\n').unwrap();
            assert!(entries.iter().any(|tool| tool.declaration.tool_id == id));
            assert!(rest.starts_with(&format!("call: tools[\"{id}\"](args)\n")));
        }
        entries.reverse();
        assert_eq!(render_resident_reference(&entries), Some(reference));
    }

    #[test]
    fn omission_message_distinguishes_budget_exhaustion_from_an_empty_catalog() {
        let schema = json!({"type": "object"});
        let mut tool = entry(&"界".repeat(260), schema);
        let reference = render_resident_reference(&[tool.clone()]).unwrap();
        assert!(reference.contains("omitted"));
        assert!(!reference.contains("\nid: "));
        tool.documentation = ToolDocumentation::OnDemand;
        assert_eq!(render_resident_reference(&[tool]), None);
        assert_eq!(render_resident_reference(&[]), None);
    }
}
