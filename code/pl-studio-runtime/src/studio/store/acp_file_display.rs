//! Host path admission and maintenance selection for ACP file display storage.
use super::StudioStore;
use anyhow::Result;
use pl_studio_storage::acp_file_display::AcpFileDisplays;
use std::path::PathBuf;

impl StudioStore {
    pub(crate) fn acp_file_displays(
        &self,
    ) -> AcpFileDisplays<'_, impl Fn(&str) -> Result<PathBuf> + Send + Sync + '_> {
        #[cfg(feature = "product-state-migration")]
        let rewrite = Some(pl_studio_migration::resource::rewrite_tree as _);
        #[cfg(not(feature = "product-state-migration"))]
        let rewrite = None;
        self.product.acp_file_displays(rewrite)
    }
}

#[cfg(test)]
use super::object::studio_object;
#[cfg(test)]
use any_agent::context::{ResourceReference, content_hash};
#[cfg(test)]
use anyhow::{bail, ensure};
#[cfg(test)]
use pl_tool::file_display::{FileDisplayReceipt, FileDisplayResult, validate_file_display_receipt};
#[cfg(test)]
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter,
    SqliteTransactionMode, TransactionOptions, TransactionTrait,
};

#[cfg(test)]
const OWNER_KIND_THREAD: &str = "thread";
#[cfg(test)]
const OBJECT_KIND_PREFIX: &str = "acpFileDisplay:";
#[cfg(test)]
const SCHEMA_VERSION: i64 = 2;

#[cfg(test)]
fn is_valid_acp_display_id(display_id: &str) -> bool {
    !display_id.is_empty()
        && display_id.len() <= 128
        && display_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

#[cfg(test)]
fn object_kind_for(display_id: &str) -> Result<String> {
    ensure!(
        is_valid_acp_display_id(display_id),
        "invalid ACP file display id"
    );
    Ok(format!("{OBJECT_KIND_PREFIX}{display_id}"))
}

#[cfg(test)]
fn decode_row(row: studio_object::Model) -> Result<FileDisplayReceipt> {
    if row.owner_kind != OWNER_KIND_THREAD || !row.object_kind.starts_with(OBJECT_KIND_PREFIX) {
        bail!("unexpected studio_object kind for ACP file display");
    }
    if row.schema_version != SCHEMA_VERSION {
        bail!(
            "unsupported ACP file display schema version {}",
            row.schema_version
        );
    }
    if content_hash(row.payload_json.as_bytes()) != row.payload_hash {
        bail!("ACP file display payload hash mismatch");
    }
    let receipt: FileDisplayReceipt = serde_json::from_str(&row.payload_json)?;
    validate_file_display_receipt(&receipt)?;
    Ok(receipt)
}

#[cfg(test)]
impl StudioStore {
    #[cfg(test)]
    pub(in crate::studio) async fn save_acp_file_display(
        &self,
        thread_id: &str,
        display_id: &str,
        receipt: &FileDisplayReceipt,
    ) -> Result<()> {
        validate_file_display_receipt(receipt)?;
        let object_kind = object_kind_for(display_id)?;
        let payload_json = serde_json::to_string(receipt)?;
        let payload_hash = content_hash(payload_json.as_bytes());
        studio_object::ActiveModel {
            owner_kind: Set(OWNER_KIND_THREAD.to_string()),
            owner_id: Set(thread_id.to_string()),
            object_kind: Set(object_kind),
            revision: Set(1),
            schema_version: Set(SCHEMA_VERSION),
            payload_json: Set(payload_json),
            payload_hash: Set(payload_hash),
            updated_at: Set(crate::studio::unix_seconds()),
        }
        .insert(self.database())
        .await?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use pl_model::completion::AttachmentModality;
    use pl_tool::file_display::FileDisplayOrigin;

    #[tokio::test]
    async fn upgrades_acp_file_display_v1_receipt_and_preserves_originals() -> Result<()> {
        use any_agent::context::ResourceReader;

        let store = StudioStore::open_memory().await?;
        let mut thread = crate::Thread::placeholder("acp-v1-receipt");
        thread.workspace_id = "project-test".into();
        thread.agent_path = thread.id.clone();
        crate::test_support::storage::register_test_thread(&store, &thread).await?;
        let resources = store.session_resources_dir(&thread.id)?;
        std::fs::create_dir_all(&resources)?;
        let bytes = b"archived ACP file";
        let digest = content_hash(bytes);
        let key = digest.strip_prefix("sha256:").unwrap();
        let legacy_file = resources.join(key);
        std::fs::write(&legacy_file, bytes)?;
        let original = serde_json::json!({"files": [{
            "status": "ready", "filename": "legacy.txt", "modality": "file",
            "origin": {"kind": "remote"},
            "resource": {
                "id": format!("pl.studio.resource:{key}"), "contentDigest": digest,
                "byteLen": bytes.len(), "mediaType": "text/plain",
            },
        }]})
        .to_string();
        let display = "legacy";
        let kind = object_kind_for(display)?;
        let row = studio_object::ActiveModel {
            owner_kind: Set(OWNER_KIND_THREAD.into()),
            owner_id: Set(thread.id.clone()),
            object_kind: Set(kind.clone()),
            revision: Set(1),
            schema_version: Set(1),
            payload_json: Set(original.clone()),
            payload_hash: Set(content_hash(original.as_bytes())),
            updated_at: Set(1),
        }
        .insert(store.database())
        .await?;

        let receipt = store
            .acp_file_displays()
            .load_receipt(&thread.id, display)
            .await?
            .expect("upgraded display receipt");
        let [FileDisplayResult::Ready { resource, .. }] = receipt.files.as_slice() else {
            anyhow::bail!("upgraded receipt has no ready file");
        };
        let key = pl_studio_storage::resource_store::resource_key(resource.id())?;
        assert_eq!(uuid::Uuid::parse_str(key)?.get_version_num(), 5);
        let resolved = store
            .acp_file_displays()
            .find_resource(&thread.id, resource.id())
            .await?
            .expect("owned resource");
        assert_eq!(
            store
                .session_resources(&thread.id)?
                .read(resolved, Default::default())
                .await?
                .as_ref(),
            bytes
        );
        assert_eq!(std::fs::read(legacy_file)?, bytes);
        let backup = studio_object::Entity::find_by_id((
            OWNER_KIND_THREAD.into(),
            thread.id.clone(),
            format!("migrationBackup:{kind}"),
        ))
        .one(store.database())
        .await?
        .expect("original receipt row");
        assert_eq!(backup.schema_version, 1);
        assert_eq!(backup.payload_json, original);
        assert_eq!(backup.payload_hash, row.payload_hash);
        let upgraded =
            studio_object::Entity::find_by_id((OWNER_KIND_THREAD.into(), thread.id, kind))
                .one(store.database())
                .await?
                .expect("updated receipt row");
        assert_eq!(upgraded.schema_version, 2);
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn acp_file_display_receipt_round_trips_and_authorizes_resources() -> Result<()> {
        let store = StudioStore::open_memory().await?;
        let resource = ResourceReference::new(
            "pl.studio.resource:0196a3b4-c5d6-7e8f-9a0b-1c2d3e4f5a6b".into(),
            128,
            "image/png".to_string(),
        )?;
        let receipt = FileDisplayReceipt {
            caption: Some("Charts".into()),
            files: vec![
                FileDisplayResult::Ready {
                    resource: resource.clone(),
                    filename: "chart.png".into(),
                    modality: AttachmentModality::Image,
                    origin: FileDisplayOrigin::Remote,
                },
                FileDisplayResult::Failed {
                    filename: "missing.txt".into(),
                    message: "not found".into(),
                },
            ],
        };
        store
            .save_acp_file_display("acp-thread-1", "disp-abc_123", &receipt)
            .await?;

        assert!(
            store
                .acp_file_displays()
                .load_receipt("acp-thread-1", "../bad")
                .await
                .is_err()
        );
        assert!(
            store
                .acp_file_displays()
                .load_receipt("other-thread", "disp-abc_123")
                .await?
                .is_none()
        );
        let loaded = store
            .acp_file_displays()
            .load_receipt("acp-thread-1", "disp-abc_123")
            .await?
            .expect("saved receipt");
        assert_eq!(loaded.caption.as_deref(), Some("Charts"));
        assert_eq!(loaded.files.len(), 2);

        let found = store
            .acp_file_displays()
            .find_resource("acp-thread-1", resource.id())
            .await?;
        assert_eq!(found, Some(resource.clone()));
        assert_eq!(
            store
                .acp_file_displays()
                .find_resource("other-thread", resource.id())
                .await?,
            None
        );
        Ok(())
    }
}
