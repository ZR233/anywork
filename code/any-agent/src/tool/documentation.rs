//! Program declarations shared by the resident Lua reference and on-demand discovery.
use std::fmt::Write;

use pl_agent_tool::{BindingKind, InputFormat, ToolDefinition};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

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

/// Full interface reference for Program tools marked resident.
pub fn render_resident(
    catalog: &[ProgramCatalogEntry],
) -> Result<Option<String>, serde_json::Error> {
    let mut reference = String::new();
    for document in documents(catalog, ToolDocumentation::Resident) {
        let execution = match document.execution {
            ProgramExecution::Awaited => "awaited",
            ProgramExecution::Spawned => "spawned",
        };
        write!(
            reference,
            "id: {}\ncall: {}\nexecution: {execution}; parallel: {}\ndescription: {}\n",
            document.id, document.call, document.parallel, document.description,
        )
        .expect("writing to String");
        match document.input {
            LuaInput::Json { schema } => {
                writeln!(
                    reference,
                    "input (json schema): {}",
                    canonical_json(schema)?
                )
                .expect("writing to String");
            }
            LuaInput::Text => reference.push_str("input: raw text\n"),
            LuaInput::Grammar { syntax, definition } => {
                writeln!(reference, "input (grammar {syntax}):\n{definition}")
                    .expect("writing to String");
            }
        }
        if let Some(schema) = document.output_schema {
            writeln!(
                reference,
                "output (json schema): {}",
                canonical_json(schema)?
            )
            .expect("writing to String");
        }
        reference.push('\n');
    }
    Ok((!reference.is_empty()).then_some(reference))
}

/// Stable revision of the on-demand interfaces. Instance and authorization identities are absent.
pub fn on_demand_documentation_digest(
    catalog: &[ProgramCatalogEntry],
) -> Result<Option<String>, serde_json::Error> {
    let documents = documents(catalog, ToolDocumentation::OnDemand);
    if documents.is_empty() {
        return Ok(None);
    }
    let mut value = serde_json::to_value(documents)?;
    value.sort_all_objects();
    Ok(Some(hex::encode(Sha256::digest(serde_json::to_vec(
        &value,
    )?))))
}

fn documents(
    catalog: &[ProgramCatalogEntry],
    documentation: ToolDocumentation,
) -> Vec<SelectedTool<'_>> {
    let mut documents = catalog
        .iter()
        .filter(|entry| entry.documentation == documentation)
        .map(SelectedTool::from)
        .collect::<Vec<_>>();
    documents.sort_unstable_by_key(|document| document.id);
    documents
}

fn canonical_json(schema: &Map<String, Value>) -> Result<String, serde_json::Error> {
    let mut value = Value::Object(schema.clone());
    value.sort_all_objects();
    serde_json::to_string(&value)
}
