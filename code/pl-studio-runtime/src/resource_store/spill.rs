use serde_json::Value;

use super::{FileResourceStore, ResourceContentRef, ResourceStoreError};

pub(crate) const LEAF_BYTES: usize = 32 * 1024;
pub(crate) const EVENT_BYTES: usize = 64 * 1024;
const MIN_SPILL_BYTES: usize = 512;

/// Stores string leaves before introducing their references. The event's shape and object keys
/// never change. Root `toolData` belongs to the event producer and is never traversed.
/// If eligible text is exhausted, structural or protocol bytes may exceed the target.
/// This operation performs blocking file IO; async writers should run it on a blocking worker.
pub fn spill_oversized_json_leaves(
    value: &mut Value,
    store: &FileResourceStore,
) -> Result<Vec<ResourceContentRef>, ResourceStoreError> {
    let mut size = serde_json::to_vec(value)?.len();
    let mut leaves = Vec::new();
    collect_leaves(value, &mut leaves, true);
    leaves.sort_by_key(|(len, _)| std::cmp::Reverse(*len));

    let mut references = Vec::new();
    for (len, leaf) in leaves {
        if len <= LEAF_BYTES && size <= EVENT_BYTES {
            break;
        }
        let original_size = serde_json::to_vec(leaf)?.len();
        let Some(text) = leaf.as_str() else { continue };
        if let Some(reference) = store.store_bytes_if_non_empty(text.as_bytes(), "text/plain")? {
            let replacement = serde_json::to_value(&reference)?;
            size = size - original_size + serde_json::to_vec(&replacement)?.len();
            *leaf = replacement;
            references.push(reference);
        }
    }
    Ok(references)
}

fn collect_leaves<'a>(value: &'a mut Value, leaves: &mut Vec<(usize, &'a mut Value)>, root: bool) {
    match value {
        Value::String(text) if text.len() > MIN_SPILL_BYTES => leaves.push((text.len(), value)),
        Value::Array(items) => {
            for item in items {
                collect_leaves(item, leaves, false);
            }
        }
        Value::Object(fields) => {
            if fields.len() == 3
                && fields.get("resourceId").is_some_and(Value::is_string)
                && fields.get("bytes").and_then(Value::as_u64).is_some()
                && fields.get("mediaType").is_some_and(Value::is_string)
            {
                return;
            }
            for (key, value) in fields {
                // The event producer may externalize this opaque value as a whole.
                if root && key == "toolData" {
                    continue;
                }
                // Only exempt the scalar itself, not nested data under a similarly named key.
                if !value.is_string() || !is_protocol_scalar(key) {
                    collect_leaves(value, leaves, false);
                }
            }
        }
        _ => {}
    }
}

fn is_protocol_scalar(key: &str) -> bool {
    key.ends_with("Id")
        || key.ends_with("_id")
        || matches!(
            key,
            "id" | "eventId"
                | "ownerEventId"
                | "resourceId"
                | "threadId"
                | "sessionId"
                | "workspaceId"
                | "runId"
                | "turnId"
                | "attemptId"
                | "callId"
                | "entityId"
                | "messageId"
                | "sourceId"
                | "parentId"
                | "agentId"
                | "providerId"
                | "modelId"
                | "taskId"
                | "attachmentId"
                | "toolName"
                | "namespace"
                | "contract"
                | "schema"
                | "type"
                | "kind"
                | "status"
                | "role"
                | "mediaType"
                | "mimeType"
                | "contentDigest"
                | "sha256"
                | "encoding"
        )
}
