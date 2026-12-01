//! On-demand model guidance from the Thread's authorized author declarations.
use crate::binding::{PreparedNativeTool, prepare_native_tool, program_schema};
use crate::tool::{
    ToolOutput,
    opaque::{CallContext, ToolCatalogEntry, ToolError, ToolExposure},
};
use pl_agent_tool::{DefinitionError, InputFormat, ToolDefinition};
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
pub enum DiscoveryResult<'a, T = SelectedTool<'a>> {
    Candidates {
        candidates: Vec<Candidate<'a>>,
        truncated: bool,
    },
    Selected {
        tools: Vec<T>,
        #[serde(rename = "unavailableIds")]
        unavailable_ids: Vec<String>,
    },
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Candidate<'a> {
    id: &'a str,
    summary: String,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelectedTool<'a> {
    id: &'a str,
    #[serde(flatten)]
    description: Value,
}

impl DiscoverTools {
    /// Prepares the same declaration for registration and author inspection.
    pub fn prepare() -> Result<PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()?.with_output_schema(program_schema::<DiscoveryResult<'_>>())
    }
}

impl pl_agent_tool::typed::TypedTool for DiscoverTools {
    const NAME: &'static str = NAME;
    const DESCRIPTION: &'static str = "Find tools with {query} or select 1–20 exact IDs with {ids}. Supply exactly one field. Search matches a literal name or family fragment and returns up to 20 summaries. Narrow the query if truncated. Select the IDs you need, including tools already shown, to get their declarations and entry-point eligibility. Top-level selections receive native declarations in the next model step. Call discover_tools alone.";
    type Args = DiscoveryInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(
        &self,
        request: Self::Args,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        discover(request, &context.catalog, describe_tool)
    }
}

/// Selects only from the owner's authorized frozen catalog. The host may supply
/// its own invocation presentation; matching, deduplication and reveal authority
/// remain here. The stable ID always comes from the catalog.
pub fn discover(
    request: DiscoveryInput,
    catalog: &[ToolCatalogEntry],
    describe: fn(&ToolCatalogEntry) -> Value,
) -> Result<ToolOutput, ToolError> {
    let catalog = catalog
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
            select(catalog, &ids, describe)
        }
    };
    Ok(
        ToolOutput::json(serde_json::to_value(result).map_err(ToolError::new)?)
            .with_revealed_tools(revealed),
    )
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
    describe: fn(&ToolCatalogEntry) -> Value,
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
            tools.push(SelectedTool {
                id: &entry.declaration.tool_id,
                description: describe(entry),
            });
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

/// SDK guidance includes the original declaration and entry-point eligibility.
/// Language-specific invocation syntax belongs to the host.
pub fn describe_tool(entry: &ToolCatalogEntry) -> Value {
    let definition = &entry.declaration.definition;
    let (top_level, nested_parallel) = match entry.exposure {
        ToolExposure::TopLevelOnly => (true, None),
        ToolExposure::NestedOnly { parallel } => (false, Some(parallel)),
        ToolExposure::Dual { parallel } => (true, Some(parallel)),
    };
    let input = match definition.input() {
        InputFormat::JsonSchema(schema) => serde_json::json!({"kind":"json", "schema":schema}),
        InputFormat::Text => serde_json::json!({"kind":"text"}),
        InputFormat::Grammar { syntax, definition } => {
            serde_json::json!({"kind":"grammar", "syntax":syntax, "definition":definition})
        }
    };
    serde_json::json!({
        "name": definition.name(),
        "description": definition.description(),
        "topLevel": top_level,
        "input": input,
        "outputSchema": definition.output_schema(),
        "nestedParallel": nested_parallel,
    })
}

pub fn discover_tools_definition() -> ToolDefinition {
    DiscoverTools::prepare()
        .expect("static discovery declaration")
        .definition()
        .clone()
}

pub fn register() -> Result<crate::tool::opaque::Registration, crate::binding::BindingError> {
    let tool = DiscoverTools::prepare()?;
    let registration = crate::binding::prepare_registration(
        NAME,
        tool.definition(),
        crate::binding::ToolCallPolicy::DirectOnly,
    )?;
    Ok(registration
        .attach(pl_agent_tool::ToolHandle::new(tool.attach(DiscoverTools)))
        .with_tool_discovery())
}
