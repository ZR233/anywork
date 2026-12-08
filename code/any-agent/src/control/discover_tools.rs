//! Read-only guidance from the Native Program catalog.
use crate::{
    binding::{
        BindingError, PreparedNativeTool, ToolCallPolicy, prepare_native_tool,
        prepare_registration, program_schema,
    },
    tool::{
        ToolOutput,
        opaque::{
            CallContext, ExecutionMode, Registration, ToolCatalogEntry, ToolError, ToolExposure,
        },
    },
};
use pl_agent_tool::{
    BindingKind, DefinitionError, InputFormat, MAX_TOOL_SUMMARY_CHARS, ToolDefinition,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

const NAME: &str = "discover_tools";

#[derive(Debug)]
pub struct DiscoverTools;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(transform = object_union)]
pub enum DiscoveryInput {
    Details {
        /// Exact, case-sensitive IDs.
        #[schemars(length(min = 1, max = 20))]
        ids: Vec<String>,
    },
    List {
        /// Case-insensitive substring of the ID or name.
        query: Option<String>,
        cursor: Option<String>,
        #[schemars(range(min = 1, max = 50))]
        limit: Option<usize>,
    },
}

// Providers require a root object. Project every allowed field without narrowing the union,
// and leave cross-field constraints on the original closed branches.
pub(super) fn object_union(schema: &mut schemars::Schema) {
    let object = schema.as_object_mut().expect("input schema object");
    let variants = object
        .get("anyOf")
        .or_else(|| object.get("oneOf"))
        .and_then(Value::as_array)
        .expect("input schema union");
    let mut field_schemas = BTreeMap::<_, Vec<&Value>>::new();
    for variant in variants {
        for (name, schema) in variant["properties"]
            .as_object()
            .expect("variant properties")
        {
            let schemas = field_schemas.entry(name.clone()).or_default();
            if !schemas.contains(&schema) {
                schemas.push(schema);
            }
        }
    }
    let properties = field_schemas
        .into_iter()
        .map(|(name, schemas)| {
            let schema = match schemas.as_slice() {
                [only] => (*only).clone(),
                _ if schemas.iter().all(|schema| schema["const"].is_string()) => {
                    let values = schemas
                        .iter()
                        .map(|schema| &schema["const"])
                        .collect::<Vec<_>>();
                    json!({"type": "string", "enum": values})
                }
                _ => json!({"anyOf": schemas}),
            };
            (name, schema)
        })
        .collect();
    let required: Vec<_> = variants[0]["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|field| {
            variants[1..].iter().all(|variant| {
                variant["required"]
                    .as_array()
                    .is_some_and(|required| required.contains(field))
            })
        })
        .cloned()
        .collect();
    object.insert("type".into(), "object".into());
    object.insert("properties".into(), Value::Object(properties));
    object.insert("additionalProperties".into(), false.into());
    if !required.is_empty() {
        object.insert("required".into(), Value::Array(required));
    }
}

/// Result shapes published by the discovery author.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum DiscoveryResult<'a> {
    List {
        tools: Vec<ListedTool<'a>>,
        #[serde(rename = "nextCursor")]
        next_cursor: Option<String>,
    },
    Details {
        tools: Vec<SelectedTool<'a>>,
        #[serde(rename = "unavailableIds")]
        unavailable_ids: Vec<String>,
    },
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct ListedTool<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub summary: Cow<'a, str>,
}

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

impl DiscoverTools {
    pub fn prepare() -> Result<PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()?.with_output_schema(program_schema::<DiscoveryResult<'_>>())
    }
}

impl pl_agent_tool::typed::TypedTool for DiscoverTools {
    const NAME: &'static str = NAME;
    const DESCRIPTION: &'static str = r#"Find authorized tools and their Lua invocation.

Call this tool directly before run_code. Browse with {"op":"list","query":"skill"}, or load exact calls and input schemas with {"op":"details","ids":["exec","apply_patch"]}. Copy the returned call into run_code. For tools marked awaited, the call returns the result directly; do not prefix it with await (Lua has no await keyword)."#;
    type Args = DiscoveryInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(
        &self,
        request: Self::Args,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        discover(request, &context.catalog)
    }
}

pub(crate) fn discover(
    request: DiscoveryInput,
    catalog: &[ToolCatalogEntry],
) -> Result<ToolOutput, ToolError> {
    let mut catalog = catalog
        .iter()
        .filter(|entry| matches!(entry.exposure, ToolExposure::Program { .. }))
        .collect::<Vec<_>>();
    catalog.sort_unstable_by_key(|entry| entry.declaration.tool_id.as_str());
    let result = match request {
        DiscoveryInput::List {
            query,
            cursor,
            limit,
        } => {
            let limit = super::page_limit(limit, 20, 50)?;
            let query = query.as_deref().unwrap_or_default().trim().to_lowercase();
            let encoded = serde_json::to_vec(&(
                &query,
                catalog
                    .iter()
                    .map(|entry| {
                        (
                            entry.instance_id.as_bytes(),
                            &entry.declaration,
                            matches!(entry.exposure, ToolExposure::Program { parallel: true }),
                            entry.execution,
                        )
                    })
                    .collect::<Vec<_>>(),
            ))
            .map_err(ToolError::new)?;
            let generation = hex::encode(Sha256::digest(&encoded));
            catalog.retain(|entry| {
                entry.declaration.tool_id.to_lowercase().contains(&query)
                    || entry
                        .declaration
                        .definition
                        .name()
                        .to_lowercase()
                        .contains(&query)
            });
            let start = super::page_start(cursor.as_deref(), &generation, catalog.len())?;
            let end = (start + limit).min(catalog.len());
            let tools = catalog[start..end]
                .iter()
                .map(|entry| {
                    let definition = &entry.declaration.definition;
                    let summary = definition.summary();
                    let summary = match summary.char_indices().nth(MAX_TOOL_SUMMARY_CHARS) {
                        Some((end, _)) => {
                            let marker = summary.floor_char_boundary(end - 1);
                            Cow::Owned(format!("{}…", &summary[..marker]))
                        }
                        None => Cow::Borrowed(summary),
                    };
                    ListedTool {
                        id: &entry.declaration.tool_id,
                        name: definition.name(),
                        summary,
                    }
                })
                .collect::<Vec<_>>();
            DiscoveryResult::List {
                tools,
                next_cursor: (end < catalog.len()).then(|| format!("{generation}:{end}")),
            }
        }
        DiscoveryInput::Details { ids } => {
            if ids.is_empty() || ids.len() > 20 || ids.iter().any(String::is_empty) {
                return Err(ToolError::new(super::ControlInputError::InvalidArgument));
            }
            let mut seen = HashSet::new();
            let mut tools = Vec::new();
            let mut unavailable = Vec::new();
            for id in ids.iter().filter(|id| seen.insert(id.as_str())) {
                match catalog
                    .binary_search_by_key(&id.as_str(), |entry| entry.declaration.tool_id.as_str())
                {
                    Ok(index) => tools.push(SelectedTool::from(catalog[index])),
                    Err(_) => unavailable.push(id.clone()),
                }
            }
            DiscoveryResult::Details {
                tools,
                unavailable_ids: unavailable,
            }
        }
    };
    serde_json::to_value(result)
        .map(ToolOutput::json)
        .map_err(ToolError::new)
}

impl<'a> From<&'a ToolCatalogEntry> for SelectedTool<'a> {
    fn from(entry: &'a ToolCatalogEntry) -> Self {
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

pub fn discover_tools_definition() -> ToolDefinition {
    DiscoverTools::prepare()
        .expect("static discovery declaration")
        .definition()
        .clone()
}

pub fn register() -> Result<Registration, BindingError> {
    let tool = DiscoverTools::prepare()?;
    let prepared = prepare_registration(NAME, tool.definition(), ToolCallPolicy::DirectOnly)?;
    Ok(prepared
        .attach(pl_agent_tool::ToolHandle::new(tool.attach(DiscoverTools)))
        .into_inline_control())
}
