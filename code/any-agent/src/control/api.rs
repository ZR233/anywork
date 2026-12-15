//! Read-only projections of the calling step's authorized Program bindings.
pub use crate::tool::documentation::{EXTERNAL_MCP_PREFIX, binding_kind, call_form};
use crate::tool::documentation::{SelectedTool, signature};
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
    /// Match ID, name, group or summary, ignoring case.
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
    let definition = &entry.declaration.definition;
    Hint {
        id: &entry.declaration.tool_id,
        name: definition.name(),
        summary: summary(entry),
        call: call_form(definition),
        args: signature(definition),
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

{} lists groups. {"query":"symbol"} or {"group":"lsp"} returns matching signatures. {"ids":["lsp_query"]} selects exact IDs. Add "full":true with ids for missing constraints, null args or output schemas. No tools are started."#;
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
        let limit = super::page_limit(limit, 20, 50)?;
        let query = query.map(|q| q.trim().to_lowercase());
        let mut groups = BTreeMap::new();
        let mut matches = Vec::new();
        for &entry in &entries {
            if group.is_none() && query.is_none() {
                *groups.entry(entry.group.as_ref()).or_insert(0usize) += 1;
                continue;
            }
            if group.as_deref().is_some_and(|g| g != entry.group.as_ref()) {
                continue;
            }
            let score = if let Some(q) = &query {
                let id = entry.declaration.tool_id.to_lowercase();
                let name = entry.declaration.definition.name().to_lowercase();
                if id == *q || name == *q {
                    0
                } else if id.contains(q) || name.contains(q) {
                    1
                } else if entry.group.to_lowercase().contains(q) {
                    2
                } else if summary(entry).to_lowercase().contains(q) {
                    3
                } else {
                    continue;
                }
            } else {
                0
            };
            matches.push((score, entry));
        }
        matches.sort_by_key(|(score, _)| *score);
        let index = group.is_none() && query.is_none();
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
                tools: matches[start..end].iter().map(|(_, e)| hint(e)).collect(),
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
