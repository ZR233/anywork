//! Read-only projections of the calling step's authorized Program bindings.
mod ranking;

pub use crate::tool::documentation::{EXTERNAL_MCP_PREFIX, binding_kind, call_form};
use crate::tool::documentation::{SelectedTool, search_signature, signature};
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
use pl_agent_tool::{DefinitionError, MAX_TOOL_SUMMARY_CHARS, ToolDefinition};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};

pub const NAME: &str = "api";

#[derive(Debug)]
pub struct Api;

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiInput {
    /// Keywords in tool names, groups, descriptions or input fields. Prefer specific words.
    pub query: Option<String>,
    /// Exact group returned by an empty query ({}).
    pub group: Option<String>,
    /// Exact IDs in desired order. Cannot be combined with search or pagination.
    #[schemars(length(min = 1, max = 20))]
    pub ids: Option<Vec<String>>,
    /// Complete declarations instead of signatures. Requires ids.
    #[serde(default)]
    pub full: bool,
    pub cursor: Option<String>,
    #[schemars(range(min = 1, max = 50))]
    /// Defaults to 6 for keyword search and 20 for browsing.
    pub limit: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
enum ApiResult<'a> {
    Groups {
        groups: BTreeMap<&'a str, usize>,
        #[serde(rename = "nextCursor")]
        next_cursor: Option<String>,
    },
    Search {
        tools: Vec<Hint<'a>>,
        #[serde(rename = "nextCursor")]
        next_cursor: Option<String>,
    },
    Signatures {
        tools: Vec<Hint<'a>>,
        #[serde(rename = "unavailableIds")]
        unavailable_ids: Vec<String>,
    },
    Details {
        tools: Vec<SelectedTool<'a>>,
        #[serde(rename = "unavailableIds")]
        unavailable_ids: Vec<String>,
    },
}

#[derive(Serialize, schemars::JsonSchema)]
struct Hint<'a> {
    id: &'a str,
    name: &'a str,
    summary: Cow<'a, str>,
    call: String,
    args: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    returns: Option<String>,
    parallel: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    spawned: bool,
}

fn summary(entry: &ToolCatalogEntry) -> Cow<'_, str> {
    let line = entry.declaration.definition.summary();
    match line.char_indices().nth(MAX_TOOL_SUMMARY_CHARS) {
        Some((end, _)) => Cow::Owned(format!("{}…", &line[..line.floor_char_boundary(end - 1)])),
        None => Cow::Borrowed(line),
    }
}

fn hint(entry: &ToolCatalogEntry) -> Hint<'_> {
    render_hint(entry, None)
}

fn render_hint(entry: &ToolCatalogEntry, search_index: Option<usize>) -> Hint<'_> {
    let definition = &entry.declaration.definition;
    let detailed = search_index.is_some_and(|index| index < 2);
    let (args, returns) = if search_index.is_some() {
        search_signature(definition, detailed)
    } else {
        (signature(definition), None)
    };
    let description = definition.description().trim();
    let is_external_mcp = definition.name().starts_with(EXTERNAL_MCP_PREFIX);
    let summary = if detailed && (!is_external_mcp || description.chars().count() <= 600) {
        Cow::Borrowed(description)
    } else {
        summary(entry)
    };
    Hint {
        id: &entry.declaration.tool_id,
        name: definition.name(),
        summary,
        call: call_form(definition),
        args,
        returns,
        parallel: matches!(entry.exposure, ToolExposure::Program { parallel: true }),
        spawned: entry.execution == ExecutionMode::Spawned,
    }
}

impl Api {
    pub fn prepare() -> Result<PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()?.with_output_schema(program_schema::<ApiResult<'_>>())
    }
}

impl pl_agent_tool::typed::TypedTool for Api {
    const NAME: &'static str = self::NAME;
    const DESCRIPTION: &'static str = r#"Find authorized Lua tools outside run_code. Reuse known calls directly.

{} lists groups. {"query":"web search weather"} ranks by name, keyword coverage and relevance. Each page expands the first two hits and lists the rest briefly. {"group":"lsp"} restricts or browses a group. {"ids":["lsp_query"]} selects exact IDs for signatures. Add "full":true with ids for missing constraints, null args or output schemas. Matches may cover only some keywords. Check each purpose before calling. If no suitable tool appears, browse the relevant group once and report any remaining limitation. No tools are started."#;
    type Args = ApiInput;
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

fn invalid() -> ToolError {
    ToolError::new(super::ControlInputError::InvalidArgument)
}

pub(crate) fn discover(
    request: ApiInput,
    catalog: &[ToolCatalogEntry],
) -> Result<ToolOutput, ToolError> {
    let ApiInput {
        query,
        group,
        ids,
        full,
        cursor,
        limit,
    } = request;
    let mut entries = catalog
        .iter()
        .filter(|e| matches!(e.exposure, ToolExposure::Program { .. }))
        .collect::<Vec<_>>();
    entries.sort_unstable_by_key(|e| e.declaration.tool_id.as_str());
    let result = if let Some(ids) = ids {
        if query.is_some()
            || group.is_some()
            || cursor.is_some()
            || limit.is_some()
            || !(1..=20).contains(&ids.len())
            || ids.iter().any(|id| id.trim().is_empty())
        {
            return Err(invalid());
        }
        let mut seen = HashSet::new();
        let mut selected = Vec::new();
        let mut unavailable_ids = Vec::new();
        for id in ids.iter().filter(|id| seen.insert(id.as_str())) {
            match entries.binary_search_by_key(&id.as_str(), |e| e.declaration.tool_id.as_str()) {
                Ok(index) => selected.push(entries[index]),
                Err(_) => unavailable_ids.push(id.clone()),
            }
        }
        if full {
            ApiResult::Details {
                tools: selected
                    .into_iter()
                    .map(|e| SelectedTool::from(&**e))
                    .collect(),
                unavailable_ids,
            }
        } else {
            ApiResult::Signatures {
                tools: selected.into_iter().map(hint).collect(),
                unavailable_ids,
            }
        }
    } else {
        if full
            || [&query, &group]
                .iter()
                .any(|s| s.as_ref().is_some_and(|s| s.trim().is_empty()))
        {
            return Err(invalid());
        }
        let query = query.as_deref().map(str::trim);
        let limit = super::page_limit(limit, if query.is_some() { 6 } else { 20 }, 50)?;
        let index = group.is_none() && query.is_none();
        let mut groups = BTreeMap::new();
        let mut matches = Vec::new();
        for &entry in &entries {
            if index {
                *groups.entry(entry.group.as_ref()).or_insert(0usize) += 1;
            } else if group.as_deref().is_none_or(|g| g == entry.group.as_ref()) {
                matches.push(entry);
            }
        }
        if let Some(query) = query {
            ranking::rank(&mut matches, query, group.is_some());
        }
        let count = if index { groups.len() } else { matches.len() };
        // Bind the cursor to this frozen, authorized view. A new instance must
        // invalidate previous pages even when the public declaration is identical.
        let generation = if cursor.is_some() || count > limit {
            let mut digest = Sha256::new();
            digest.update(serde_json::to_vec(&(query, group)).map_err(ToolError::new)?);
            for entry in entries {
                digest.update(entry.instance_id.as_bytes());
            }
            hex::encode(digest.finalize())
        } else {
            String::new()
        };
        let start = super::page_start(cursor.as_deref(), &generation, count)?;
        let end = (start + limit).min(count);
        let next_cursor = (end < count).then(|| format!("{generation}:{end}"));
        if index {
            ApiResult::Groups {
                groups: groups.into_iter().skip(start).take(limit).collect(),
                next_cursor,
            }
        } else {
            ApiResult::Search {
                tools: matches[start..end]
                    .iter()
                    .enumerate()
                    .map(|(i, e)| render_hint(e, query.map(|_| i)))
                    .collect(),
                next_cursor,
            }
        }
    };
    serde_json::to_value(result)
        .map(ToolOutput::json)
        .map_err(ToolError::new)
}
pub fn api_definition() -> ToolDefinition {
    Api::prepare()
        .expect("static discovery declaration")
        .definition()
        .clone()
}

pub fn register() -> Result<Registration, BindingError> {
    let tool = Api::prepare()?;
    let prepared = prepare_registration(NAME, tool.definition(), ToolCallPolicy::DirectOnly)?;
    Ok(prepared
        .attach(pl_agent_tool::ToolHandle::new(tool.attach(Api)))
        .into_inline_control())
}
