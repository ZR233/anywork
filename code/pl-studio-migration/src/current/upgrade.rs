//! Directional conversion of a retained legacy Current document into the current schema.

use std::path::Path;

use any_agent::thread::current::{CURRENT_SCHEMA_VERSION, ThreadCurrent};
use anyhow::Result;
use serde_json::Value;

mod saved_tools;

use crate::{resource, tool_result};

/// `version` is the already verified legacy schema of `bytes`.
pub(super) fn decode_legacy(
    bytes: &[u8],
    thread_id: &str,
    version: u32,
    resources: &Path,
) -> Result<ThreadCurrent> {
    let mut old: Value = serde_json::from_slice(bytes)?;
    resource::rewrite_tree(&mut old, resources)?;
    if version == 1 {
        tool_result::upgrade_state(&mut old)?;
    }
    if version <= 2 {
        if let Some(tools) = old.pointer_mut("/state/discoveredTools") {
            saved_tools::upgrade_catalog(tools)?;
        }
        if let Some(tools) = old.pointer_mut("/modelCall/tools") {
            saved_tools::upgrade_catalog(tools)?;
        }
    }
    old["schemaVersion"] = CURRENT_SCHEMA_VERSION.into();
    let mut current = ThreadCurrent::from_json(&serde_json::to_vec(&old)?, thread_id)?;
    if version == 1 {
        tool_result::upgrade_pending_tool_messages(&mut current.state)?;
    }
    Ok(current)
}
