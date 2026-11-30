//! On-demand model guidance from the Thread's authorized author declarations.
use crate::binding::{PreparedNativeTool, prepare_native_tool, program_schema};
use pl_agent_tool::{DefinitionError, InputFormat, ToolDefinition};
use pl_core::tool::{
    ToolOutput,
    opaque::{CallContext, ToolCatalogEntry, ToolError, ToolExposure},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const NAME: &str = "discover_tools";
const LIMIT: usize = 20;
const SUMMARY_CHARS: usize = 120;

/// Search by name or select tools by their stable catalog IDs.
#[derive(Debug)]
pub struct DiscoverTools;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[schemars(transform = discovery_object_schema)]
pub enum DiscoveryInput {
    Search {
        /// Case-insensitive literal substring of the ID or tool name. Use a family fragment such
        /// as `mcp__server__`. Trimmed empty text lists the first 20. Search reveals no tools.
        query: String,
    },
    Select {
        /// Exact, case-sensitive IDs in selection order. Duplicates are ignored after their
        /// first occurrence. Missing or unauthorized IDs are reported as unavailable.
        #[schemars(length(min = 1, max = 20))]
        ids: Vec<String>,
    },
}

// Function callers need the two parameters at the root. Each derived variant
// declares one required property and rejects all others.
fn discovery_object_schema(schema: &mut schemars::Schema) {
    let object = schema.as_object_mut().expect("discovery schema object");
    let Some(Value::Array(variants)) = object.remove("anyOf") else {
        panic!("discovery schema must be a union of single-property objects");
    };
    let properties = variants
        .iter()
        .flat_map(|variant| {
            variant["properties"]
                .as_object()
                .expect("discovery variant properties")
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    object.insert("type".into(), "object".into());
    object.insert("properties".into(), Value::Object(properties));
    object.insert("additionalProperties".into(), false.into());
    object.insert("minProperties".into(), 1.into());
    object.insert("maxProperties".into(), 1.into());
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
enum DiscoveryResult<'a> {
    Candidates {
        candidates: Vec<Candidate<'a>>,
        truncated: bool,
    },
    Selected {
        tools: Vec<SelectedTool<'a>>,
        #[serde(rename = "unavailableIds")]
        unavailable_ids: Vec<String>,
    },
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Candidate<'a> {
    id: &'a str,
    summary: String,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SelectedTool<'a> {
    id: &'a str,
    name: &'a str,
    description: &'a str,
    top_level: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    lua: Option<LuaBinding<'a>>,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct LuaBinding<'a> {
    call: String,
    parallel: bool,
    input: LuaInput<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_schema: Option<Value>,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum LuaInput<'a> {
    Json {
        schema: Value,
    },
    Text,
    Grammar {
        syntax: &'a str,
        definition: &'a str,
    },
}

impl DiscoverTools {
    /// Prepares the same declaration for registration and author inspection.
    pub fn prepare() -> Result<PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()?.with_output_schema(program_schema::<DiscoveryResult<'_>>())
    }
}

impl pl_agent_tool::typed::TypedTool for DiscoverTools {
    const NAME: &'static str = NAME;
    const DESCRIPTION: &'static str = "Find tools with {query} or select 1–20 exact IDs with {ids}. Supply exactly one field. Search matches a literal name or family fragment and returns up to 20 summaries. Narrow the query if truncated. Select the IDs you need, including tools already shown, to get their guidance. Top-level selections receive native declarations in the next model step. Lua selections include the call form and schemas for the next exec. Call discover_tools alone.";
    type Args = DiscoveryInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(
        &self,
        request: Self::Args,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let catalog = context
            .catalog
            .iter()
            .filter(|entry| entry.declaration.tool_id != NAME);
        let (result, revealed) = match request {
            DiscoveryInput::Search { query } => (search(catalog, &query), Vec::new()),
            DiscoveryInput::Select { ids } => {
                if ids.is_empty() || ids.len() > LIMIT || ids.iter().any(String::is_empty) {
                    return Err(ToolError::new(std::io::Error::other(
                        "ids must contain 1–20 nonempty exact IDs",
                    )));
                }
                select(catalog, &ids)
            }
        };
        Ok(
            ToolOutput::json(serde_json::to_value(result).map_err(ToolError::new)?)
                .with_revealed_tools(revealed),
        )
    }
}

fn search<'a>(
    catalog: impl Iterator<Item = &'a ToolCatalogEntry>,
    query: &str,
) -> DiscoveryResult<'a> {
    let query = query.trim().to_lowercase();
    let mut matches = catalog.filter(|entry| {
        let declaration = &entry.declaration;
        declaration.tool_id.to_lowercase().contains(&query)
            || declaration
                .definition
                .name()
                .to_lowercase()
                .contains(&query)
    });
    let candidates = matches
        .by_ref()
        .take(LIMIT)
        .map(|entry| {
            let description = entry.declaration.definition.description().trim();
            let first_line = description.lines().next().unwrap_or_default();
            let summary = match first_line.char_indices().nth(SUMMARY_CHARS) {
                Some((end, _)) => format!("{}…", &first_line[..end]),
                None => first_line.to_owned(),
            };
            Candidate {
                id: &entry.declaration.tool_id,
                summary,
            }
        })
        .collect();
    DiscoveryResult::Candidates {
        candidates,
        truncated: matches.next().is_some(),
    }
}

fn select<'a>(
    catalog: impl Iterator<Item = &'a ToolCatalogEntry>,
    ids: &[String],
) -> (DiscoveryResult<'a>, Vec<String>) {
    let catalog = catalog
        .map(|entry| (entry.declaration.tool_id.as_str(), entry))
        .collect::<HashMap<_, _>>();
    let mut seen = HashSet::with_capacity(ids.len());
    let mut tools = Vec::new();
    let mut revealed = Vec::new();
    let mut unavailable_ids = Vec::new();
    for id in ids.iter().filter(|id| seen.insert(id.as_str())) {
        if let Some(entry) = catalog.get(id.as_str()) {
            tools.push(SelectedTool::from(*entry));
            revealed.push(id.clone());
        } else {
            unavailable_ids.push(id.clone());
        }
    }
    (
        DiscoveryResult::Selected {
            tools,
            unavailable_ids,
        },
        revealed,
    )
}

impl<'a> From<&'a ToolCatalogEntry> for SelectedTool<'a> {
    fn from(entry: &'a ToolCatalogEntry) -> Self {
        let definition = &entry.declaration.definition;
        let (top_level, parallel) = match entry.exposure {
            ToolExposure::TopLevelOnly => (true, None),
            ToolExposure::NestedOnly { parallel } => (false, Some(parallel)),
            ToolExposure::Dual { parallel } => (true, Some(parallel)),
        };
        Self {
            id: &entry.declaration.tool_id,
            name: definition.name(),
            description: definition.description(),
            top_level,
            lua: parallel.map(|parallel| LuaBinding {
                call: crate::lua::call_form(definition),
                parallel,
                input: match definition.input() {
                    InputFormat::JsonSchema(schema) => LuaInput::Json {
                        schema: model_schema(schema),
                    },
                    InputFormat::Text => LuaInput::Text,
                    InputFormat::Grammar { syntax, definition } => {
                        LuaInput::Grammar { syntax, definition }
                    }
                },
                output_schema: definition.output_schema().map(model_schema),
            }),
        }
    }
}

fn model_schema(schema: &Value) -> Value {
    let mut projected = schema.clone();
    pl_model::completion::tool_schema::project_schema_for_model(&mut projected);
    projected
}

pub fn discover_tools_definition() -> ToolDefinition {
    DiscoverTools::prepare()
        .expect("static discovery declaration")
        .definition()
        .clone()
}

#[cfg(test)]
mod tests {
    use super::{DiscoveryInput, SelectedTool, ToolCatalogEntry, ToolDefinition, ToolExposure};
    use pl_agent_tool::typed::decode_json;
    use pl_core::model::ModelToolDeclaration;
    use serde_json::json;

    #[test]
    fn discovery_requires_exactly_one_request_mode() {
        let definition = super::discover_tools_definition();
        let pl_agent_tool::InputFormat::JsonSchema(schema) = definition.input() else {
            panic!("discovery must declare JSON arguments");
        };
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["properties"]["query"]["type"], "string");
        assert_eq!(schema["properties"]["ids"]["type"], "array");
        assert_eq!(schema["properties"]["ids"]["items"]["type"], "string");
        assert_eq!(schema["minProperties"], 1);
        assert_eq!(schema["maxProperties"], 1);
        assert_eq!(schema["additionalProperties"], false);
        for valid in [r#"{"query":""}"#, r#"{"ids":["plan_current","plan_next"]}"#] {
            assert!(decode_json::<DiscoveryInput>(valid).is_ok(), "{valid}");
        }
        for invalid in [
            r#"{}"#,
            r#"{"query":"plan","ids":["plan_current"]}"#,
            r#"{"ids":"plan_current"}"#,
        ] {
            assert!(decode_json::<DiscoveryInput>(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn native_guidance_uses_lua_values_for_json_and_strings_for_text() {
        let cases = [
            (
                ToolDefinition::json(
                    "list_mcp_resources",
                    "List resources",
                    json!({"type":"object"}),
                )
                .unwrap(),
                r#"tools["list_mcp_resources"](args)"#,
                json!({"kind":"json","schema":{"type":"object"}}),
            ),
            (
                ToolDefinition::text("notes", "Write notes").unwrap(),
                r#"tools["notes"](text)"#,
                json!({"kind":"text"}),
            ),
        ];
        for (definition, call, input) in cases {
            let entry = ToolCatalogEntry {
                declaration: std::sync::Arc::new(ModelToolDeclaration {
                    tool_id: definition.name().into(),
                    definition,
                    allow_programmatic: false,
                    presentation_contract: None,
                }),
                exposure: ToolExposure::NestedOnly { parallel: false },
            };
            let result = serde_json::to_value(SelectedTool::from(&entry)).unwrap();
            assert_eq!(
                result["lua"],
                json!({"call":call,"input":input,"parallel":false})
            );
        }
    }
}
