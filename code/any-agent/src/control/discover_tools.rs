//! Read-only guidance from the Native Program catalog.
use crate::tool::documentation::SelectedTool;
pub use crate::tool::documentation::{EXTERNAL_MCP_PREFIX, binding_kind, call_form};
use crate::{
    binding::{
        BindingError, PreparedNativeTool, ToolCallPolicy, prepare_native_tool,
        prepare_registration, program_schema,
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolCatalogEntry, ToolError, ToolExposure},
    },
};
use pl_agent_tool::{DefinitionError, MAX_TOOL_SUMMARY_CHARS, ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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

impl DiscoverTools {
    pub fn prepare() -> Result<PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()?.with_output_schema(program_schema::<DiscoveryResult<'_>>())
    }
}

impl pl_agent_tool::typed::TypedTool for DiscoverTools {
    const NAME: &'static str = NAME;
    const DESCRIPTION: &'static str = r#"Find available tools and their Lua signatures.

Use only when you need a missing tool signature or parameter, or when a specific interface changes. Reuse known signatures directly in run_code. Search with {"op":"list","query":"skill"}, or get exact declarations by ID with {"op":"details","ids":["git_status"]}."#;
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
            let matches = catalog
                .iter()
                .copied()
                .filter(|entry| {
                    entry.declaration.tool_id.to_lowercase().contains(&query)
                        || entry
                            .declaration
                            .definition
                            .name()
                            .to_lowercase()
                            .contains(&query)
                })
                .collect::<Vec<_>>();
            // A terminal first page neither validates nor produces a cursor. Avoid encoding
            // every tool schema on this path. Other pages still bind the full catalog.
            let generation = if cursor.is_some() || matches.len() > limit {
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
                hex::encode(Sha256::digest(&encoded))
            } else {
                String::new()
            };
            let catalog = matches;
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
                    Ok(index) => tools.push(SelectedTool::from(&**catalog[index])),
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
