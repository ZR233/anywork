//! Original private assembly ownership, before catalog publication. Not a second directory.
use anyhow::{Context, Result, ensure};
use sea_orm::{ConnectionTrait, TransactionTrait};
use serde::{Deserialize, Serialize};

use crate::{
    host_execution::HostExecutionAllocation,
    product_database::ProductDatabase,
    studio_objects::{
        PersistedStudioObject, checked_bump_revision, list_deletion_aux, list_objects,
        load_deletion_aux, load_object_row, load_validated_object, put_object,
    },
    thread_delete::DeletePhase,
    workspace_identity::WorkspaceIdentity,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparationIdentity {
    pub thread_id: String,
    pub workspace_id: String,
    pub parent_id: Option<String>,
    pub root_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PreparationBinding {
    /// The owner has not acquired authority for physical side effects.
    Unbound,
    Bound {
        identity: WorkspaceIdentity,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PreparationSave {
    Unattached,
    Required,
    Confirmed,
}

/// Physical disposal is independent of producer retirement and of the archive operation's first
/// successful write. Only Remove+retired or TempCleaned proves no disposable responsibility remains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PreparationDisposition {
    Pending,
    Remove,
    ArchivePreserve,
    TempCleaned,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparationRemovalProgress {
    pub removal_started: bool,
    pub cleaned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparationStorage {
    pub incarnation: String,
    pub required_through: u64,
    /// Written only by that incarnation after Closed, its original flush and writer join.
    pub closed_receipt: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadPreparationRecord {
    pub identity: PreparationIdentity,
    pub revision: u64,
    pub binding: PreparationBinding,
    pub save: PreparationSave,
    pub storage: Option<PreparationStorage>,
    pub disposition: PreparationDisposition,
    pub stopped: bool,
    /// A real stop under the durable deletion scope, independent of any save receipt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deletion_stopped: bool,
    pub retired: bool,
    pub published: bool,
    /// Missing in old records: an existing target then has no proof of unstarted removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_cleanup: Option<PreparationRemovalProgress>,
}

#[derive(Debug, thiserror::Error)]
enum PreparationObjectError {
    #[error("preparation identity mismatch")]
    Identity,
    #[error("cyclic preparation identity")]
    Cycle,
    #[error("preparation retirement precedes producer ACK")]
    RetirementAck,
    #[error("preparation stop precedes save ACK")]
    SaveAck,
    #[error("deletion stop ACK is missing")]
    DeletionAck,
    #[error("attached obligation cannot be unattached")]
    Attachment,
    #[error("missing storage incarnation")]
    Incarnation,
    #[error("preparation save does not match its original closed receipt")]
    ClosedReceipt,
    #[error("private save has no original storage obligation")]
    Storage,
    #[error("temp cleanup precedes original resource retirement")]
    Cleanup,
}

impl PreparationObjectError {
    fn reason(&self) -> &'static str {
        match self {
            Self::Identity => "preparation_identity",
            Self::Cycle => "preparation_cycle",
            Self::RetirementAck => "preparation_retirement_ack",
            Self::SaveAck => "preparation_save_ack",
            Self::DeletionAck => "preparation_deletion_ack",
            Self::Attachment => "preparation_attachment",
            Self::Incarnation => "preparation_incarnation",
            Self::ClosedReceipt => "preparation_closed_receipt",
            Self::Storage => "preparation_storage",
            Self::Cleanup => "preparation_cleanup",
        }
    }
}

impl PersistedStudioObject for ThreadPreparationRecord {
    type PersistenceDto = Self;
    const OWNER_KIND: &'static str = "thread";
    const OBJECT_KIND: &'static str = "threadPreparation";
    const SCHEMA_VERSION: i64 = 2;
    fn revision(&self) -> u64 {
        self.revision
    }
    fn to_persistence_dto(&self) -> Self {
        self.clone()
    }
    fn from_persistence_dto(dto: Self) -> Result<Self> {
        Ok(dto)
    }
    fn deletion_reason(error: &anyhow::Error) -> Option<&'static str> {
        error
            .downcast_ref::<PreparationObjectError>()
            .map(PreparationObjectError::reason)
    }

    fn validate_owner(&self, owner: &str) -> Result<()> {
        ensure!(
            self.identity.thread_id == owner
                && !self.identity.workspace_id.is_empty()
                && !self.identity.root_id.is_empty(),
            PreparationObjectError::Identity
        );
        ensure!(
            self.identity.parent_id.as_deref() != Some(owner),
            PreparationObjectError::Cycle
        );
        if let PreparationBinding::Bound { identity } = &self.binding {
            WorkspaceIdentity::canonical(identity.endpoint.clone(), identity.root.clone())?;
        }
        ensure!(
            !self.retired || self.stopped,
            PreparationObjectError::RetirementAck
        );
        ensure!(
            !self.stopped || self.save != PreparationSave::Required || self.deletion_stopped,
            PreparationObjectError::SaveAck
        );
        ensure!(
            !self.deletion_stopped || self.stopped,
            PreparationObjectError::DeletionAck
        );
        match (&self.storage, self.save) {
            (None, PreparationSave::Unattached) => {}
            (Some(storage), save) => {
                ensure!(
                    save != PreparationSave::Unattached,
                    PreparationObjectError::Attachment
                );
                ensure!(
                    !storage.incarnation.is_empty(),
                    PreparationObjectError::Incarnation
                );
                ensure!(
                    (save == PreparationSave::Confirmed)
                        == storage
                            .closed_receipt
                            .is_some_and(|through| through >= storage.required_through),
                    PreparationObjectError::ClosedReceipt
                );
            }
            _ => anyhow::bail!(PreparationObjectError::Storage),
        }
        ensure!(
            self.disposition != PreparationDisposition::TempCleaned || self.retired,
            PreparationObjectError::Cleanup
        );
        Ok(())
    }
}

/// Failed durable preparation I/O; rule rejections are not tagged with this stage.
#[derive(Debug, thiserror::Error)]
#[error("Could not load or save the conversation preparation record")]
pub struct PreparationStorageError(#[source] pub anyhow::Error);

fn preparation_storage(source: impl Into<anyhow::Error>) -> PreparationStorageError {
    PreparationStorageError(source.into())
}

async fn load_preparation(
    db: &impl ConnectionTrait,
    id: &str,
) -> Result<Option<ThreadPreparationRecord>> {
    load_validated_object(db, id)
        .await
        .map_err(|source| preparation_storage(source).into())
}

impl ProductDatabase {
    pub async fn thread_preparation(&self, id: &str) -> Result<Option<ThreadPreparationRecord>> {
        load_preparation(self.connection(), id).await
    }

    pub async fn thread_preparation_for_deletion(
        &self,
        id: &str,
    ) -> Result<Option<ThreadPreparationRecord>> {
        load_deletion_aux(self.connection(), id).await
    }

    pub async fn begin_deletion_preparation(
        &self,
        identity: PreparationIdentity,
        published: bool,
    ) -> Result<()> {
        // An existing unreadable record is not an empty slot. Never replace its owner/binding.
        if load_object_row::<ThreadPreparationRecord>(self.connection(), &identity.thread_id)
            .await?
            .is_some()
        {
            if let Some(previous) = self
                .thread_preparation_for_deletion(&identity.thread_id)
                .await?
            {
                ensure!(
                    previous.identity == identity,
                    "preparation original owner changed"
                );
            }
            return Ok(());
        }
        self.record_thread_preparation(identity, published).await
    }

    pub async fn thread_preparations(&self) -> Result<Vec<ThreadPreparationRecord>> {
        list_objects(self.connection()).await
    }

    pub async fn thread_preparations_for_deletion(&self) -> Result<Vec<ThreadPreparationRecord>> {
        list_deletion_aux(self.connection()).await
    }

    /// Records preparation using the caller's known publication baseline, without loading Current.
    pub async fn record_thread_preparation(
        &self,
        identity: PreparationIdentity,
        published: bool,
    ) -> Result<()> {
        let transaction = self
            .connection()
            .begin()
            .await
            .map_err(preparation_storage)?;
        if let Some(previous) = load_preparation(&transaction, &identity.thread_id).await? {
            ensure!(
                previous.identity == identity,
                "preparation original owner changed"
            );
        } else {
            let value = ThreadPreparationRecord {
                identity,
                revision: 1,
                binding: PreparationBinding::Unbound,
                save: PreparationSave::Unattached,
                storage: None,
                disposition: PreparationDisposition::Pending,
                stopped: false,
                deletion_stopped: false,
                retired: false,
                published,
                workspace_cleanup: None,
            };
            value
                .validate_owner(&value.identity.thread_id)
                .map_err(preparation_storage)?;
            put_object(
                &transaction,
                &value.identity.thread_id,
                &value,
                crate::unix_seconds(),
            )
            .await
            .map_err(preparation_storage)?;
        }
        transaction.commit().await.map_err(preparation_storage)?;
        Ok(())
    }

    async fn change_preparation(
        &self,
        id: &str,
        change: impl FnOnce(&mut ThreadPreparationRecord) -> Result<()>,
    ) -> Result<()> {
        let transaction = self
            .connection()
            .begin()
            .await
            .map_err(preparation_storage)?;
        let mut value = load_preparation(&transaction, id)
            .await?
            .context("private preparation has no durable original owner")
            .map_err(preparation_storage)?;
        change(&mut value)?;
        checked_bump_revision(&mut value.revision, "preparation").map_err(preparation_storage)?;
        value.validate_owner(id).map_err(preparation_storage)?;
        put_object(&transaction, id, &value, crate::unix_seconds())
            .await
            .map_err(preparation_storage)?;
        transaction.commit().await.map_err(preparation_storage)?;
        Ok(())
    }

    /// Must commit before the first workspace/session/worktree mutation at this binding.
    pub async fn bind_thread_preparation(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        self.change_preparation(id, |value| {
            match &value.binding {
                PreparationBinding::Unbound => {
                    ensure!(
                        !value.stopped,
                        "stopped preparation cannot acquire a physical binding"
                    );
                    value.binding = PreparationBinding::Bound {
                        identity: identity.clone(),
                    };
                    value.workspace_cleanup = Some(PreparationRemovalProgress {
                        removal_started: false,
                        cleaned: false,
                    });
                }
                PreparationBinding::Bound { identity: previous } => ensure!(
                    previous == identity,
                    "preparation frozen physical binding changed"
                ),
            }
            Ok(())
        })
        .await
    }

    /// Moves one preparation's frozen physical binding onto the checkout it now describes.
    ///
    /// Only a checkout relocation keeps the same identity and endpoint and changes the root the
    /// preparation was bound to, so every other binding change is still refused. The caller owns
    /// the paired frozen workspace identity of that same relocation.
    pub async fn relocate_thread_preparation_binding(
        &self,
        id: &str,
        from: &WorkspaceIdentity,
        to: &WorkspaceIdentity,
    ) -> Result<()> {
        ensure!(
            from.endpoint == to.endpoint,
            "preparation relocation cannot change its physical endpoint"
        );
        self.change_preparation(id, |value| match &mut value.binding {
            PreparationBinding::Bound { identity } => {
                ensure!(
                    identity == from,
                    "preparation relocation does not match its frozen binding"
                );
                *identity = to.clone();
                Ok(())
            }
            PreparationBinding::Unbound => {
                anyhow::bail!("preparation relocation requires an existing physical binding")
            }
        })
        .await
    }

    pub async fn require_preparation_save(
        &self,
        id: &str,
        incarnation: &str,
        through: u64,
    ) -> Result<()> {
        self.change_preparation(id, |value| {
            ensure!(
                !value.stopped,
                "stopped private preparation cannot attach execution storage"
            );
            ensure!(
                value.storage.is_none(),
                "original storage obligation already exists"
            );
            value.save = PreparationSave::Required;
            value.storage = Some(PreparationStorage {
                incarnation: incarnation.into(),
                required_through: through,
                closed_receipt: None,
            });
            Ok(())
        })
        .await
    }

    pub async fn target_preparation_save(
        &self,
        id: &str,
        incarnation: &str,
        through: u64,
    ) -> Result<()> {
        self.change_preparation(id, |value| {
            let storage = value
                .storage
                .as_mut()
                .context("missing original storage obligation")?;
            ensure!(
                storage.incarnation == incarnation,
                "storage incarnation changed"
            );
            ensure!(
                through >= storage.required_through,
                "original save watermark regressed"
            );
            storage.required_through = through;
            Ok(())
        })
        .await
    }

    pub async fn confirm_preparation_save(
        &self,
        id: &str,
        incarnation: &str,
        through: u64,
    ) -> Result<()> {
        self.change_preparation(id, |value| {
            let storage = value
                .storage
                .as_mut()
                .context("missing original storage obligation")?;
            ensure!(
                storage.incarnation == incarnation,
                "storage incarnation changed"
            );
            ensure!(
                through >= storage.required_through,
                "original save watermark is unconfirmed"
            );
            storage.closed_receipt = Some(through);
            value.save = PreparationSave::Confirmed;
            Ok(())
        })
        .await
    }

    /// The original request provably never registered a Current writer for its Core, so nothing
    /// owes the checkpoint it recorded. Only that same request, before any receipt, retracts its
    /// own obligation; no closed receipt is written and no later owner may do this.
    pub async fn revoke_preparation_save(&self, id: &str, incarnation: &str) -> Result<()> {
        self.change_preparation(id, |value| {
            ensure!(
                !value.stopped,
                "stopped private preparation keeps its original storage obligation"
            );
            let storage = value
                .storage
                .as_mut()
                .context("missing original storage obligation")?;
            ensure!(
                storage.incarnation == incarnation,
                "storage incarnation changed"
            );
            ensure!(
                storage.closed_receipt.is_none(),
                "original save is already confirmed"
            );
            value.save = PreparationSave::Unattached;
            value.storage = None;
            Ok(())
        })
        .await
    }

    pub async fn set_preparation_disposition(
        &self,
        id: &str,
        disposition: PreparationDisposition,
    ) -> Result<()> {
        self.change_preparation(id, |value| {
            ensure!(
                value.disposition != PreparationDisposition::ArchivePreserve
                    || disposition == PreparationDisposition::ArchivePreserve,
                "archive preserve responsibility cannot become ordinary removal"
            );
            ensure!(
                !value.retired
                    || value.disposition == disposition
                    || value.disposition == PreparationDisposition::Pending,
                "completed original disposal cannot change policy"
            );
            ensure!(
                disposition != PreparationDisposition::TempCleaned,
                "cleanup requires both temp ACKs"
            );
            value.disposition = disposition;
            Ok(())
        })
        .await
    }

    pub async fn confirm_preparation_temp_cleanup(
        &self,
        identity: &PreparationIdentity,
        binding: &PreparationBinding,
    ) -> Result<()> {
        self.change_preparation(&identity.thread_id, |value| {
            ensure!(
                value.identity == *identity && value.binding == *binding,
                "temp cleanup owner changed"
            );
            ensure!(
                value.stopped && value.retired && value.save != PreparationSave::Required,
                "original stop/save/retirement ACK is pending"
            );
            ensure!(
                matches!(
                    value.disposition,
                    PreparationDisposition::ArchivePreserve | PreparationDisposition::TempCleaned
                ),
                "temp cleanup has no archive preserve responsibility"
            );
            value.disposition = PreparationDisposition::TempCleaned;
            Ok(())
        })
        .await
    }

    pub async fn confirm_preparation_stop(&self, id: &str) -> Result<()> {
        self.change_preparation(id, |value| {
            ensure!(
                value.save != PreparationSave::Required,
                "private checkpoint is still unconfirmed"
            );
            value.stopped = true;
            Ok(())
        })
        .await
    }

    pub async fn require_preparation_deletion(
        &self,
        record: &ThreadPreparationRecord,
    ) -> Result<()> {
        let deletion = self
            .thread_delete(&record.identity.root_id)
            .await?
            .context("private stop has no durable deletion scope")?;
        ensure!(
            deletion
                .members
                .iter()
                .any(|member| member.identity == record.identity
                    && (member.execution == record.binding
                        // An admitted preparation may acquire its first immutable binding after
                        // Sealed. The deletion owner freezes that original binding after its join.
                        || (member.execution == PreparationBinding::Unbound
                            && deletion.phase == DeletePhase::Sealed))),
            "private deletion binding is outside its durable scope"
        );
        Ok(())
    }

    pub async fn confirm_preparation_stop_for_deletion(&self, id: &str) -> Result<()> {
        let record = self
            .thread_preparation(id)
            .await?
            .context("private deletion owner missing")?;
        self.require_preparation_deletion(&record).await?;
        self.change_preparation(id, |value| {
            ensure!(
                value.identity == record.identity && value.binding == record.binding,
                "private deletion owner changed"
            );
            value.stopped = true;
            value.deletion_stopped = true;
            Ok(())
        })
        .await
    }

    pub async fn confirm_preparation_retirement(&self, id: &str) -> Result<()> {
        // Check both owners under the same transaction as retirement. A first allocation
        // intent cannot race a successful retirement and appear afterwards.
        let tx = self
            .connection()
            .begin()
            .await
            .map_err(preparation_storage)?;
        let mut record = load_preparation(&tx, id)
            .await?
            .context("missing preparation owner")
            .map_err(preparation_storage)?;
        if !record.published
            && !record.deletion_stopped
            && matches!(
                record.disposition,
                PreparationDisposition::Pending | PreparationDisposition::Remove
            )
        {
            let allocation: Option<HostExecutionAllocation> = load_validated_object(&tx, id)
                .await
                .map_err(preparation_storage)?;
            ensure!(
                allocation.is_none_or(|allocation| allocation.removed),
                "host allocation cleanup is unfinished; preparation cannot retire"
            );
            if record.disposition == PreparationDisposition::Remove
                && matches!(record.binding, PreparationBinding::Bound { .. })
            {
                ensure!(
                    record
                        .workspace_cleanup
                        .is_some_and(|progress| progress.cleaned),
                    "workspace allocation cleanup is unfinished; preparation cannot retire"
                );
            }
        }
        ensure!(
            record.stopped,
            "private producers have not acknowledged stop"
        );
        record.retired = true;
        checked_bump_revision(&mut record.revision, "preparation").map_err(preparation_storage)?;
        record.validate_owner(id).map_err(preparation_storage)?;
        put_object(&tx, id, &record, crate::unix_seconds())
            .await
            .map_err(preparation_storage)?;
        tx.commit().await.map_err(preparation_storage)?;
        Ok(())
    }

    pub async fn preparation_workspace_cleanup(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<Option<PreparationRemovalProgress>> {
        let record = self
            .thread_preparation(id)
            .await?
            .context("workspace cleanup has no preparation owner")?;
        require_workspace_removal_owner(&record, identity)?;
        Ok(record.workspace_cleanup)
    }

    pub async fn begin_preparation_workspace_removal(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        self.change_preparation(id, |record| {
            require_workspace_removal_owner(record, identity)?;
            let progress = record
                .workspace_cleanup
                .as_mut()
                .context("legacy workspace removal progress is unknown; preserved")?;
            ensure!(
                !progress.cleaned && !progress.removal_started,
                "previous workspace allocation removal is unresolved; preserved"
            );
            progress.removal_started = true;
            Ok(())
        })
        .await
    }

    pub async fn confirm_preparation_workspace_cleanup(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        self.change_preparation(id, |record| {
            require_workspace_removal_owner(record, identity)?;
            let progress = record
                .workspace_cleanup
                .get_or_insert(PreparationRemovalProgress {
                    removal_started: false,
                    cleaned: false,
                });
            progress.cleaned = true;
            Ok(())
        })
        .await
    }

    pub async fn publish_preparation(&self, id: &str) -> Result<()> {
        self.change_preparation(id, |value| {
            ensure!(
                !matches!(
                    value.disposition,
                    PreparationDisposition::ArchivePreserve | PreparationDisposition::TempCleaned
                ),
                "archive preserve responsibility cannot be discharged by publication"
            );
            value.published = true;
            Ok(())
        })
        .await
    }
}

fn require_workspace_removal_owner(
    record: &ThreadPreparationRecord,
    identity: &WorkspaceIdentity,
) -> Result<()> {
    ensure!(
        !record.published
            && record.stopped
            && !record.deletion_stopped
            && record.disposition == PreparationDisposition::Remove
            && matches!(&record.binding, PreparationBinding::Bound { identity: original } if original == identity),
        "workspace removal differs from its original stopped preparation owner"
    );
    Ok(())
}
