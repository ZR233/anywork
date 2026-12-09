//! Explicit upgrade-only decoding of the former SHA-addressed resource identities.
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use uuid::Uuid;

use pl_studio_storage::resource_store::RESOURCE_ID_PREFIX;

const LEGACY_SHA256_RESOURCE_NAMESPACE: Uuid =
    Uuid::from_u128(0xa143_8359_cdb1_48be_8e52_41a3_c872_0790);

fn legacy_key(id: &str) -> Option<&str> {
    id.strip_prefix(RESOURCE_ID_PREFIX)
        .filter(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub(crate) fn materialize(root: &Path, key: &str, len: u64) -> Result<String> {
    ensure!(
        key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid legacy resource key"
    );
    let uuid = Uuid::new_v5(&LEGACY_SHA256_RESOURCE_NAMESPACE, key.as_bytes());
    let source = root.join(key);
    publish(&source, root, &uuid.to_string(), len)?;
    Ok(format!("{RESOURCE_ID_PREFIX}{uuid}"))
}

pub(crate) fn publish(source: &Path, root: &Path, key: &str, len: u64) -> Result<()> {
    let destination = root.join(key);
    pl_studio_storage::resource_store::ensure_no_links(&destination)?;
    match std::fs::symlink_metadata(&destination) {
        Ok(metadata) => {
            ensure!(
                metadata.is_file() && metadata.len() == len,
                "invalid migrated resource {destination:?}"
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            pl_studio_storage::resource_store::ensure_no_links(source)?;
            let metadata = std::fs::symlink_metadata(source)
                .with_context(|| format!("locate legacy resource {source:?}"))?;
            ensure!(
                metadata.is_file() && metadata.len() == len,
                "invalid legacy resource {source:?}"
            );
            pl_studio_storage::resource_store::prepare_resource_directory(root)?;
            match std::fs::hard_link(source, &destination) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    pl_studio_storage::resource_store::ensure_no_links(&destination)?;
                    let metadata = std::fs::symlink_metadata(&destination)?;
                    ensure!(
                        metadata.is_file() && metadata.len() == len,
                        "invalid migrated resource {destination:?}"
                    );
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("publish legacy resource {destination:?}"));
                }
            }
        }
        Err(error) => return Err(error.into()),
    }
    #[cfg(unix)]
    pl_studio_storage::resource_store::sync_resource_directory(root)?;
    Ok(())
}

/// Rewrites producer-owned structured references, not arbitrary text posing as an ID.
/// JSON-string envelopes are opened only for known resource-bearing producers.
pub(crate) fn rewrite_tree(value: &mut Value, root: &Path) -> Result<bool> {
    match value {
        Value::Object(fields) => {
            let old = fields.len() == 4
                && fields.get("contentDigest").is_some_and(Value::is_string)
                && fields.get("id").is_some_and(Value::is_string)
                && fields.get("byteLen").and_then(Value::as_u64).is_some()
                && fields.get("mediaType").is_some_and(Value::is_string);
            let normalized = fields.len() == 3
                && fields.get("resourceId").is_some_and(Value::is_string)
                && fields.get("bytes").and_then(Value::as_u64).is_some()
                && fields.get("mediaType").is_some_and(Value::is_string);
            if old || normalized {
                let id = fields[if old { "id" } else { "resourceId" }]
                    .as_str()
                    .unwrap();
                let len = fields[if old { "byteLen" } else { "bytes" }]
                    .as_u64()
                    .unwrap();
                let next = if let Some(key) = legacy_key(id) {
                    if old {
                        ensure!(
                            fields["contentDigest"].as_str() == Some(&format!("sha256:{key}")),
                            "legacy resource digest differs from its ID"
                        );
                    }
                    materialize(root, key, len)?
                } else if old {
                    id.to_owned()
                } else {
                    return Ok(false);
                };
                let media_type = fields["mediaType"].clone();
                *value =
                    serde_json::json!({"resourceId": next, "bytes": len, "mediaType": media_type});
                return Ok(true);
            }
            if matches!(
                fields.get("format").and_then(Value::as_str),
                Some(
                    "pl.model.attachment"
                        | "pl.studio.retained-tool-resource"
                        | "pl.tool.files"
                        | "pl.tool.exec"
                )
            ) && let Some(content) = fields.get_mut("content")
                && let Some(text) = content.as_str()
            {
                let mut nested = serde_json::from_str(text)?;
                if rewrite_tree(&mut nested, root)? {
                    *content = Value::String(serde_json::to_string(&nested)?);
                    return Ok(true);
                }
                return Ok(false);
            }
            let mut changed = false;
            for (name, field) in fields {
                if !matches!(name.as_str(), "toolData" | "arguments") {
                    changed |= rewrite_tree(field, root)?;
                }
            }
            Ok(changed)
        }
        Value::Array(values) => {
            let mut changed = false;
            for value in values {
                changed |= rewrite_tree(value, root)?;
            }
            Ok(changed)
        }
        _ => Ok(false),
    }
}
