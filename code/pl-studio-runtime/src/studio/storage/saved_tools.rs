//! Published declaration envelope used by Current 1/2 and historical checkpoints.

use any_agent::{
    context::OpaquePayload,
    model::{ModelToolDeclaration, ToolPresentationContract},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SavedToolDeclaration {
    tool_id: String,
    declaration: OpaquePayload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    presentation_contract: Option<ToolPresentationContract>,
}

impl SavedToolDeclaration {
    fn into_current(self) -> Result<ModelToolDeclaration> {
        ensure!(!self.tool_id.is_empty(), "empty saved tool identity");
        let (definition, allow_programmatic) =
            pl_model::runtime::migration::decode_saved_tool_definition(&self.declaration)
                .with_context(|| format!("decode saved declaration for {}", self.tool_id))?;
        Ok(ModelToolDeclaration {
            tool_id: self.tool_id,
            definition,
            allow_programmatic,
            presentation_contract: self.presentation_contract,
        })
    }
}

pub(crate) fn upgrade_catalog(catalog: &mut Value) -> Result<()> {
    for tool in catalog
        .as_array_mut()
        .context("invalid saved tool catalog")?
    {
        let saved: SavedToolDeclaration = serde_json::from_value(tool.take())?;
        *tool = serde_json::to_value(saved.into_current()?)?;
    }
    Ok(())
}
