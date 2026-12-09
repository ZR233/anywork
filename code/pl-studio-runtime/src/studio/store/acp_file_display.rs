//! Host-persisted file display receipts for ACP sessions (`studio_objects`).
use super::{StudioStore, object::studio_object};
use any_agent::context::{ResourceReference, content_hash};
use anyhow::{Result, bail, ensure};
use pl_tool::file_display::{FileDisplayReceipt, FileDisplayResult, validate_file_display_receipt};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter,
    SqliteTransactionMode, TransactionOptions, TransactionTrait,
};

const OWNER_KIND_THREAD: &str = "thread";
const OBJECT_KIND_PREFIX: &str = "acpFileDisplay:";
const SCHEMA_VERSION: i64 = 2;

pub(in crate::studio) fn is_valid_acp_display_id(display_id: &str) -> bool {
    !display_id.is_empty()
        && display_id.len() <= 128
        && display_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn object_kind_for(display_id: &str) -> Result<String> {
    ensure!(
        is_valid_acp_display_id(display_id),
        "invalid ACP file display id"
    );
    Ok(format!("{OBJECT_KIND_PREFIX}{display_id}"))
}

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

impl StudioStore {
    async fn migrate_acp_file_display(
        &self,
        row: studio_object::Model,
    ) -> Result<FileDisplayReceipt> {
        if row.schema_version != 1 {
            return decode_row(row);
        }
        let root = self.session_resources_dir(&row.owner_id)?;
        let tx = self
            .database()
            .begin_with_options(TransactionOptions {
                sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
                ..Default::default()
            })
            .await?;
        let current =
            studio_object::Entity::find_by_id((row.owner_kind, row.owner_id, row.object_kind))
                .one(&tx)
                .await?
                .ok_or_else(|| anyhow::anyhow!("ACP file display disappeared"))?;
        if current.schema_version != 1 {
            tx.commit().await?;
            return decode_row(current);
        }
        ensure!(
            content_hash(current.payload_json.as_bytes()) == current.payload_hash,
            "ACP file display payload hash mismatch"
        );
        let mut document: serde_json::Value = serde_json::from_str(&current.payload_json)?;
        pl_studio_migration::resource::rewrite_tree(&mut document, &root)?;
        let receipt: FileDisplayReceipt = serde_json::from_value(document)?;
        validate_file_display_receipt(&receipt)?;
        let mut backup: studio_object::ActiveModel = current.clone().into();
        backup.object_kind = Set(format!("migrationBackup:{}", current.object_kind));
        backup.insert(&tx).await?;
        let payload_json = serde_json::to_string(&receipt)?;
        let mut updated: studio_object::ActiveModel = current.into();
        updated.payload_hash = Set(content_hash(payload_json.as_bytes()));
        updated.payload_json = Set(payload_json);
        updated.schema_version = Set(SCHEMA_VERSION);
        updated.update(&tx).await?;
        tx.commit().await?;
        Ok(receipt)
    }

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

    pub(in crate::studio) async fn load_acp_file_display(
        &self,
        thread_id: &str,
        display_id: &str,
    ) -> Result<Option<FileDisplayReceipt>> {
        let object_kind = object_kind_for(display_id)?;
        let Some(row) = studio_object::Entity::find_by_id((
            OWNER_KIND_THREAD.to_string(),
            thread_id.to_string(),
            object_kind,
        ))
        .one(self.database())
        .await?
        else {
            return Ok(None);
        };
        self.migrate_acp_file_display(row).await.map(Some)
    }

    pub(crate) async fn find_acp_file_display_resource(
        &self,
        thread_id: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceReference>> {
        let rows = studio_object::Entity::find()
            .filter(studio_object::Column::OwnerKind.eq(OWNER_KIND_THREAD))
            .filter(studio_object::Column::OwnerId.eq(thread_id))
            .filter(studio_object::Column::ObjectKind.starts_with(OBJECT_KIND_PREFIX))
            .all(self.database())
            .await?;
        for row in rows {
            let receipt = self.migrate_acp_file_display(row).await?;
            for file in receipt.files {
                if let FileDisplayResult::Ready { resource, .. } = file
                    && resource.id() == resource_id
                {
                    return Ok(Some(resource));
                }
            }
        }
        Ok(None)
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
            .load_acp_file_display(&thread.id, display)
            .await?
            .expect("upgraded display receipt");
        let [FileDisplayResult::Ready { resource, .. }] = receipt.files.as_slice() else {
            anyhow::bail!("upgraded receipt has no ready file");
        };
        let key = pl_studio_storage::resource_store::resource_key(resource.id())?;
        assert_eq!(uuid::Uuid::parse_str(key)?.get_version_num(), 5);
        let resolved = store
            .find_acp_file_display_resource(&thread.id, resource.id())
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
                .load_acp_file_display("acp-thread-1", "../bad")
                .await
                .is_err()
        );
        assert!(
            store
                .load_acp_file_display("other-thread", "disp-abc_123")
                .await?
                .is_none()
        );
        let loaded = store
            .load_acp_file_display("acp-thread-1", "disp-abc_123")
            .await?
            .expect("saved receipt");
        assert_eq!(loaded.caption.as_deref(), Some("Charts"));
        assert_eq!(loaded.files.len(), 2);

        let found = store
            .find_acp_file_display_resource("acp-thread-1", resource.id())
            .await?;
        assert_eq!(found, Some(resource.clone()));
        assert_eq!(
            store
                .find_acp_file_display_resource("other-thread", resource.id())
                .await?,
            None
        );
        Ok(())
    }
}
