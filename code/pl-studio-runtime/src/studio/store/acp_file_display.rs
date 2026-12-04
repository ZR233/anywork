//! Host-persisted file display receipts for ACP sessions (`studio_objects`).
use super::{StudioStore, object::studio_object};
use any_agent::context::{ResourceReference, content_hash};
use anyhow::{Result, bail, ensure};
use pl_tool::file_display::{FileDisplayReceipt, FileDisplayResult, validate_file_display_receipt};
#[cfg(test)]
use sea_orm::{ActiveModelTrait, ActiveValue::Set};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

const OWNER_KIND_THREAD: &str = "thread";
const OBJECT_KIND_PREFIX: &str = "acpFileDisplay:";
const SCHEMA_VERSION: i64 = 1;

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
        decode_row(row).map(Some)
    }

    pub(in crate::studio) async fn find_acp_file_display_resource(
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
            let receipt = decode_row(row)?;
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
    async fn acp_file_display_receipt_round_trips_and_authorizes_resources() -> Result<()> {
        let store = StudioStore::open_memory().await?;
        let digest = format!("sha256:{}", "1".repeat(64));
        let resource = ResourceReference::new(
            format!("pl.studio.resource:{}", "1".repeat(64)),
            digest,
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
