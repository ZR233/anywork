//! Explicit upgrade-only maintenance of retained pre-current Current documents.
//!
//! Header inspection stays available in every build: a build without the `current-migration`
//! feature must still identify a legacy document and refuse it before any producer state is
//! decoded, any resource is materialized or any byte is replaced.

use std::path::Path;

use any_agent::thread::current::ThreadCurrent;
use anyhow::Result;

/// Retained producer schemas this module can convert. Every other schema stays unread.
pub const LEGACY_SCHEMA_VERSIONS: std::ops::RangeInclusive<u32> = 1..=3;

#[cfg(feature = "current-migration")]
mod upgrade;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Header {
    schema_version: u32,
}

/// Reads only the declared schema, never the producer state behind it.
pub fn schema_version(bytes: &[u8]) -> Result<u32> {
    Ok(serde_json::from_slice::<Header>(bytes)?.schema_version)
}

/// Whether the declared schema is one this module owns.
pub fn is_legacy(version: u32) -> bool {
    LEGACY_SCHEMA_VERSIONS.contains(&version)
}

/// Converts one retained legacy document into the current schema.
///
/// A build without `current-migration` refuses before touching the document or its resources, so
/// the caller keeps the original bytes and every retained resource in place.
pub fn decode_legacy(
    bytes: &[u8],
    thread_id: &str,
    version: u32,
    resources: &Path,
) -> Result<ThreadCurrent> {
    #[cfg(feature = "current-migration")]
    {
        upgrade::decode_legacy(bytes, thread_id, version, resources)
    }
    #[cfg(not(feature = "current-migration"))]
    {
        let _ = (bytes, thread_id, resources);
        anyhow::bail!(
            "Current schema {version} requires a build with the current-migration feature"
        )
    }
}

#[cfg(all(test, not(feature = "current-migration")))]
mod refusal_tests {
    use super::*;

    /// The refusal must leave the document and every retained resource exactly as they were,
    /// including when a legacy resource would otherwise be materialized into the same directory.
    #[test]
    fn refuses_a_legacy_document_before_writing_any_resource() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let resources = directory.path().join("resources");
        std::fs::create_dir(&resources)?;
        let key = "0".repeat(64);
        std::fs::write(resources.join(&key), b"legacy material")?;
        let document = serde_json::json!({
            "schemaVersion": 3,
            "state": {"context": {"records": [{
                "content": [{"reference": {
                    "id": format!("pl.studio.resource:{key}"),
                    "contentDigest": format!("sha256:{key}"),
                    "byteLen": 15,
                    "mediaType": "text/plain",
                }}],
            }]}},
        });
        let original = serde_json::to_vec(&document)?;

        let error = decode_legacy(&original, "legacy-refusal", 3, &resources)
            .expect_err("a build without current-migration cannot decode a legacy document");
        assert!(
            error.to_string().contains("current-migration"),
            "the refusal must name the missing capability: {error}"
        );
        assert_eq!(
            std::fs::read_dir(&resources)?.count(),
            1,
            "no legacy resource may be materialized before the refusal"
        );
        assert_eq!(std::fs::read(resources.join(&key))?, b"legacy material");
        Ok(())
    }
}
