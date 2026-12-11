//! The original archive/deletion transfer and product retirements use one SQLite transaction.
use anyhow::Result;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseTransaction, Statement, TransactionTrait};

use super::StudioStorage;
use crate::{
    studio_objects::{PersistedStudioObject, load_deletion_aux, load_object_row, put_object},
    thread_delete::ThreadDeleteOperation,
};

impl StudioStorage {
    /// Session selects the physical scope; only this transaction can publish transferred
    /// archive progress and the deletion seal together.
    pub async fn begin_thread_removal(&self) -> Result<ThreadRemovalTransaction<'_>> {
        Ok(ThreadRemovalTransaction {
            store: self,
            transaction: self.database().begin().await?,
            recorded_at: crate::unix_seconds(),
        })
    }
}

pub struct ThreadRemovalTransaction<'a> {
    store: &'a StudioStorage,
    transaction: DatabaseTransaction,
    recorded_at: i64,
}

impl ThreadRemovalTransaction<'_> {
    pub async fn load_deletion_archive<T: PersistedStudioObject>(
        &self,
        archive_key: &str,
    ) -> Result<Option<T>> {
        load_deletion_aux(&self.transaction, archive_key).await
    }

    pub async fn has_archive<T: PersistedStudioObject>(&self, archive_key: &str) -> Result<bool> {
        Ok(load_object_row::<T>(&self.transaction, archive_key)
            .await?
            .is_some())
    }

    pub async fn save_archive<T: PersistedStudioObject>(
        &self,
        archive_key: &str,
        archive: &T,
    ) -> Result<()> {
        put_object(&self.transaction, archive_key, archive, self.recorded_at).await
    }

    pub async fn save_deletion(&self, deletion: &ThreadDeleteOperation) -> Result<()> {
        put_object(
            &self.transaction,
            &deletion.root_id,
            deletion,
            self.recorded_at,
        )
        .await
    }

    pub async fn retire_thread_product_facts(
        &self,
        operation: &ThreadDeleteOperation,
    ) -> Result<()> {
        operation.validate_owner(&operation.root_id)?;
        anyhow::ensure!(
            operation
                .members
                .iter()
                .all(|member| member.execution_deleted
                    && member.host_deleted
                    && member
                        .host_execution
                        .as_ref()
                        .is_none_or(|entry| entry.cleaned)),
            "delete phase precedes independent execution cleanup",
        );
        // ACP skips Native physical storage, not its local product records. Keep the
        // Thread and Agent namespaces separate even when their raw IDs happen to match.
        for id in &operation.thread_ids {
            self.transaction
                .execute_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    // WorktreeLease's persisted category is `agent`, but its validated owner
                    // is explicitly owner_thread_id. Do not extend that to other Agent objects.
                    "DELETE FROM studio_objects WHERE owner_id=? AND
                 (owner_kind='thread' OR (owner_kind='agent' AND object_kind='worktreeLease'))",
                    [id.clone().into()],
                ))
                .await?;
            // Product retirement precedes directory deletion. Missing directory members on
            // recovery cannot authorize deletion of an Agent guessed from a Thread ID.
            let Some(agent) = self.store.catalog().agent_by_thread(id) else {
                continue;
            };
            self.transaction
                .execute_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    "DELETE FROM agent_evaluations WHERE agent_id=? OR parent_agent_id=?",
                    [agent.agent_id.clone().into(), agent.agent_id.clone().into()],
                ))
                .await?;
            self.transaction
                .execute_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    "DELETE FROM agent_evaluation_watermarks WHERE agent_id=? OR parent_agent_id=?",
                    [agent.agent_id.clone().into(), agent.agent_id.into()],
                ))
                .await?;
        }
        self.transaction.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
            "DELETE FROM studio_objects WHERE owner_kind='archive' AND owner_id=? AND object_kind='threadArchive'",
            [format!("thread:{}", operation.root_id).into()])).await?;
        Ok(())
    }

    pub async fn commit(self) -> Result<()> {
        Ok(self.transaction.commit().await?)
    }
}
