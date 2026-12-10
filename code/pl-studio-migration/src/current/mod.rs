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
pub mod approval;
#[cfg(feature = "current-migration")]
pub mod model_producer;
#[cfg(feature = "current-migration")]
pub mod plan;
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
/// The declared schema is re-derived from `bytes`; no caller-supplied label is trusted. An
/// unreadable, current or unknown schema is refused before the document is interpreted, so no
/// resource is materialized and no byte is replaced.
///
/// A build without `current-migration` refuses before touching the document or its resources, so
/// the caller keeps the original bytes and every retained resource in place.
pub fn decode_legacy(bytes: &[u8], thread_id: &str, resources: &Path) -> Result<ThreadCurrent> {
    let version = schema_version(bytes)?;
    anyhow::ensure!(
        is_legacy(version),
        "Current schema {version} is not a retained legacy schema"
    );
    #[cfg(feature = "current-migration")]
    {
        upgrade::decode_legacy(bytes, thread_id, version, resources)
    }
    #[cfg(not(feature = "current-migration"))]
    {
        let _ = (thread_id, resources);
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

        let error = decode_legacy(&original, "legacy-refusal", &resources)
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

#[cfg(all(test, feature = "current-migration"))]
mod tests {
    use super::*;
    use any_agent::context::{
        ContextContent, ContextRecord, ContextSource, ResourceReference, content_hash,
    };
    use any_agent::thread::current::{CURRENT_SCHEMA_VERSION, RuntimeEpoch};
    use pl_studio_storage::resource_store::RESOURCE_ID_PREFIX;

    const THREAD: &str = "legacy-schema-guard";
    const MATERIAL: &[u8] = b"retained legacy material";

    /// A complete current document whose only legacy element is a pre-UUID resource reference.
    fn document_with_legacy_resource(schema: serde_json::Value) -> Result<Vec<u8>> {
        let digest = content_hash(MATERIAL);
        let key = digest.strip_prefix("sha256:").expect("sha256 digest");
        let legacy_id = format!("{RESOURCE_ID_PREFIX}{key}");
        let reference = ResourceReference::new(
            legacy_id.clone(),
            MATERIAL.len() as u64,
            "text/plain".into(),
        )?;
        let mut current = ThreadCurrent::new(THREAD.into(), RuntimeEpoch::new());
        current.state.context.records = vec![ContextRecord {
            id: "legacy-resource".into(),
            turn_id: None,
            source: ContextSource::User,
            content: vec![ContextContent::Resource { reference }],
            tool_calls: Vec::new(),
            tool_data: Default::default(),
        }]
        .into();
        let mut document = serde_json::to_value(current)?;
        document["schemaVersion"] = schema;
        document["state"]["context"]["records"][0]["content"][0]["reference"] = serde_json::json!({
            "id": legacy_id,
            "contentDigest": digest,
            "byteLen": MATERIAL.len(),
            "mediaType": "text/plain",
        });
        Ok(serde_json::to_vec(&document)?)
    }

    fn retained_resources(root: &std::path::Path) -> Result<(std::path::PathBuf, String)> {
        let resources = root.join("resources");
        std::fs::create_dir(&resources)?;
        let digest = content_hash(MATERIAL);
        let key = digest
            .strip_prefix("sha256:")
            .expect("sha256 digest")
            .to_owned();
        std::fs::write(resources.join(&key), MATERIAL)?;
        Ok((resources, key))
    }

    /// The fixture converts when its schema is supported, so no refusal below can be explained by
    /// an unparsable or otherwise invalid document.
    #[test]
    fn supported_legacy_schema_converts_and_materializes_its_resource() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (resources, _key) = retained_resources(directory.path())?;
        let bytes = document_with_legacy_resource(3.into())?;

        let current = decode_legacy(&bytes, THREAD, &resources)?;

        assert_eq!(current.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(
            std::fs::read_dir(&resources)?.count(),
            2,
            "a supported legacy document must still materialize its resource"
        );
        Ok(())
    }

    /// An unsupported, current or unreadable declared schema is refused before the document is
    /// interpreted, so no legacy resource is materialized.
    #[test]
    fn refuses_unsupported_schemas_before_materializing_any_resource() -> Result<()> {
        for (label, schema) in [
            ("current", serde_json::json!(CURRENT_SCHEMA_VERSION)),
            ("unknown", serde_json::json!(9)),
            ("invalid", serde_json::json!("3")),
        ] {
            let directory = tempfile::tempdir()?;
            let (resources, key) = retained_resources(directory.path())?;
            let bytes = document_with_legacy_resource(schema)?;

            let error = decode_legacy(&bytes, THREAD, &resources)
                .expect_err("only a retained legacy schema may be converted");
            assert!(
                !format!("{error:#}").contains("materialize"),
                "{label}: the refusal must precede resource handling: {error:#}"
            );
            assert_eq!(
                std::fs::read_dir(&resources)?.count(),
                1,
                "{label}: no legacy resource may be materialized before the refusal"
            );
            assert_eq!(std::fs::read(resources.join(&key))?, MATERIAL);
        }
        Ok(())
    }
}
