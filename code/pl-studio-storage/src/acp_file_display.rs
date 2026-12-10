//! Host-persisted file display receipts for ACP sessions (`studio_objects`).
use crate::studio_objects::studio_object;
use any_agent::context::{ResourceReference, content_hash};
use anyhow::{Result, bail, ensure};
use pl_tool::file_display::{FileDisplayReceipt, FileDisplayResult, validate_file_display_receipt};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    SqliteTransactionMode, TransactionOptions, TransactionTrait,
};
use std::path::{Path, PathBuf};

const OWNER_KIND_THREAD: &str = "thread";
const OBJECT_KIND_PREFIX: &str = "acpFileDisplay:";
const SCHEMA_VERSION: i64 = 2;

fn is_valid_acp_display_id(display_id: &str) -> bool {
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

pub type RewriteLegacyResources = fn(&mut serde_json::Value, &Path) -> Result<bool>;

pub struct AcpFileDisplays<'a, R> {
    db: &'a DatabaseConnection,
    resources: R,
    rewrite_legacy: Option<RewriteLegacyResources>,
}

impl<'a, R> AcpFileDisplays<'a, R>
where
    R: Fn(&str) -> Result<PathBuf> + Send + Sync,
{
    pub fn new(
        db: &'a DatabaseConnection,
        resources: R,
        rewrite_legacy: Option<RewriteLegacyResources>,
    ) -> Self {
        Self {
            db,
            resources,
            rewrite_legacy,
        }
    }

    async fn migrate_acp_file_display(
        &self,
        row: studio_object::Model,
    ) -> Result<FileDisplayReceipt> {
        if row.schema_version != 1 {
            return decode_row(row);
        }
        let rewrite = self.rewrite_legacy.ok_or_else(|| {
            anyhow::anyhow!("ACP file display schema 1 requires product state maintenance")
        })?;
        let root = (self.resources)(&row.owner_id)?;
        let tx = self
            .db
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
        rewrite(&mut document, &root)?;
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

    pub async fn load_receipt(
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
        .one(self.db)
        .await?
        else {
            return Ok(None);
        };
        self.migrate_acp_file_display(row).await.map(Some)
    }

    pub async fn find_resource(
        &self,
        thread_id: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceReference>> {
        let rows = studio_object::Entity::find()
            .filter(studio_object::Column::OwnerKind.eq(OWNER_KIND_THREAD))
            .filter(studio_object::Column::OwnerId.eq(thread_id))
            .filter(studio_object::Column::ObjectKind.starts_with(OBJECT_KIND_PREFIX))
            .all(self.db)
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
