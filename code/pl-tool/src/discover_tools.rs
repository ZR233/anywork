//! On-demand model guidance from the Thread's authorized author declarations.
use crate::binding::{PreparedNativeTool, prepare_native_tool, program_schema};
use any_agent::tool::{
    ToolOutput,
    opaque::{CallContext, ToolCatalogEntry, ToolError, ToolExposure},
};
use pl_agent_tool::{DefinitionError, InputFormat, ToolDefinition};
use serde::Serialize;
use serde_json::Value;

const NAME: &str = "discover_tools";

/// Search by name or select tools by their stable catalog IDs.
#[derive(Debug)]
pub struct DiscoverTools;

pub use any_agent::control::discover_tools::DiscoveryInput;

type DiscoveryResult<'a> =
    any_agent::control::discover_tools::DiscoveryResult<'a, SelectedTool<'a>>;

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
        any_agent::control::discover_tools::discover(request, &context.catalog, |entry| {
            serde_json::to_value(SelectedTool::from(entry))
                .expect("discovery presentation is JSON data")
        })
    }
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
