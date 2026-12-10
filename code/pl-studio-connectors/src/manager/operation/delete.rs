use super::*;
use crate::manager::compat::BotCompatibility;
use crate::manager::owner::ReceiptDurability;
use pl_tool::workspace::{move_owned_path, write_file_atomically};
use std::fs;
use std::io;

// Runtime-owned delete/history integration scenarios remain in delete_tests.rs for migration.

// The cleared config is moved out of the active name with the platform's durable
// move primitive. An empty marker then retires the ID without retaining the config.
const DELETED_CONFIG: &str = "config.deleted";

impl BotOperationOwner {
    pub(super) async fn execute_delete(
        &self,
        operation_id: String,
        expected_config_revision: u64,
        owner_epoch: &str,
    ) -> Result<BotsCommandReply, FeishuError> {
        let managed = self.runtime.managed(&self.bot_id).await?;
        let previous = managed.config.lock().await.clone();
        if previous.config_revision != expected_config_revision {
            return Err(stale_revision_error());
        }
        {
            let _admission = managed.admission.lock().await;
            self.runtime.reject_if_sealed()?;
            managed.deleting.store(true, Ordering::Release);
        }
        let result = self.delete_config(&managed, previous, &operation_id).await;
        if let Err(error) = result {
            self.set_managed_diagnostic(&managed, DiagnosticSlot::Directory, error.diagnostic())
                .await;
            self.runtime.publish().await;
            return Err(error);
        }

        self.runtime.unpublish_deleted_bot(&self.bot_id).await;
        // Previous save/registration completions can retain credential material.
        self.executor.forget_previous().await;
        self.runtime.publish().await;
        Ok(self
            .runtime
            .reply(operation_id, true, owner_epoch, ReceiptDurability::Durable)
            .await)
    }

    async fn delete_config(
        &self,
        managed: &Arc<ManagedBot>,
        mut previous: BotConfigFile,
        operation_id: &str,
    ) -> Result<(), FeishuError> {
        if let ConnectionQuiesce::StopFailed(error) = self.quiesce_old_connection(managed).await {
            return Err(error);
        }
        self.close_conversations().await?;

        let dir = self.runtime.inner.paths.bot_dir(&self.bot_id);
        let loaded = load_config_for_recovery(&dir, self.runtime.inner.compatibility)?;
        if has_credential_journal(&dir) {
            let settled = match self.verify_recovered_directory(loaded, None).await {
                VerifiedDirectory::Determined(settled) => settled,
                VerifiedDirectory::Unpublished => return Err(unverified_error()),
                VerifiedDirectory::Uncertain(error) | VerifiedDirectory::Unverified(error) => {
                    return Err(error);
                }
            };
            self.finalize_delete_clear(&settled, None).await?;
            if settled.commit.config.config_revision != previous.config_revision {
                return Err(stale_revision_error());
            }
            previous = settled.commit.config;
        } else if loaded.is_none() {
            // A previous move may have completed before the caller received a result.
            return self.finish_config_removal(previous).await;
        } else if loaded.as_ref() != Some(&previous) {
            return Err(unverified_error());
        }

        let mut target = previous.clone();
        target.enabled = false;
        target.bump();
        let transaction = self
            .prepare_gate_commit(
                Some(&previous),
                target,
                BotSecretUpdate::Clear,
                operation_id,
                PrepareVisibility::Publish,
            )
            .await?;
        self.finalize_delete_clear(&transaction.settled, Some(&previous))
            .await?;
        let commit = transaction.settled.commit;
        if commit.decision != CredentialDecision::Applied {
            return Err(transaction
                .gate_rejection
                .unwrap_or_else(|| not_applied_error(&commit)));
        }
        self.finish_config_removal(commit.config).await
    }

    async fn finalize_delete_clear(
        &self,
        settled: &SettledCommit,
        previous: Option<&BotConfigFile>,
    ) -> Result<(), FeishuError> {
        let finalized = self
            .finalize_commit(
                settled,
                previous,
                FinalizeOptions {
                    start_connection: false,
                    coordinate_connection: false,
                    clear_pairing: None,
                },
            )
            .await?;
        if let Some(error) = finalized.connection_error {
            return Err(error);
        }
        let commit = &settled.commit;
        if commit.decision == CredentialDecision::Uncertain {
            return Err(uncertain_error(&commit.operation_id));
        }
        if !matches!(commit.operation, BotCredentialOperation::Idle) {
            return Err(FeishuError::new(
                FeishuErrorKind::Unavailable,
                "bot credential cleanup is pending; refresh and retry deletion",
                true,
                None,
            ));
        }
        Ok(())
    }

    async fn finish_config_removal(&self, cleared: BotConfigFile) -> Result<(), FeishuError> {
        let watch = {
            let records = self.runtime.inner.bots.lock().await;
            records.get(&self.bot_id).map(|record| record.watch.clone())
        };
        if let Some(watch) = watch {
            watch.lock().await.join().await?;
        }
        let dir = self.runtime.inner.paths.bot_dir(&self.bot_id);
        let bot_id = self.bot_id.clone();
        let compatibility = self.runtime.inner.compatibility;
        self.executor
            .run_blocking(&self.bot_id, move || {
                let config_path = dir.join("config.toml");
                let deleted_path = dir.join(DELETED_CONFIG);
                if !is_cleared(&cleared, &bot_id) || has_credential_journal(&dir) {
                    return Err(unverified_error());
                }
                if let Some(config) = compatibility.try_load_config(&config_path)? {
                    if config != cleared {
                        return Err(unverified_error());
                    }
                    move_owned_path(&config_path, &deleted_path).map_err(removal_error)?;
                }
                if compatibility.try_load_config(&config_path)?.is_some() {
                    return Err(unverified_error());
                }
                // Re-establish directory durability even if an earlier replace returned a sync
                // error after leaving an already empty marker.
                finish_deleted_marker(&deleted_path, &bot_id, Some(&cleared), compatibility)
            })
            .await
    }

    pub(super) fn reject_retired_id(&self) -> Result<(), FeishuError> {
        let marker = self
            .runtime
            .inner
            .paths
            .bot_dir(&self.bot_id)
            .join(DELETED_CONFIG);
        if deleted_marker_size(&marker)?.is_some() {
            return Err(FeishuError::new(
                FeishuErrorKind::NotFound,
                "bot configuration was deleted",
                false,
                None,
            ));
        }
        Ok(())
    }
}

pub(in crate::manager::operation) fn recover_removed_config(
    dir: &Path,
    bot_id: &str,
    compatibility: BotCompatibility,
) -> Result<bool, FeishuError> {
    let marker = dir.join(DELETED_CONFIG);
    let Some(size) = deleted_marker_size(&marker)? else {
        return Ok(false);
    };
    if size != 0 {
        finish_deleted_marker(&marker, bot_id, None, compatibility)?;
    }
    Ok(true)
}

fn finish_deleted_marker(
    marker: &Path,
    bot_id: &str,
    expected: Option<&BotConfigFile>,
    compatibility: BotCompatibility,
) -> Result<(), FeishuError> {
    let size = deleted_marker_size(marker)?.ok_or_else(unverified_error)?;
    if size != 0 {
        let config = compatibility.load_config(marker)?;
        if !is_cleared(&config, bot_id) || expected.is_some_and(|expected| expected != &config) {
            return Err(unverified_error());
        }
    }
    write_file_atomically(marker, b"").map_err(removal_error)
}

fn is_cleared(config: &BotConfigFile, bot_id: &str) -> bool {
    config.id == bot_id && !config.enabled && config.selected_ref.is_none()
}

fn deleted_marker_size(marker: &Path) -> Result<Option<u64>, FeishuError> {
    match fs::symlink_metadata(marker) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata.len())),
        Ok(_) => Err(unverified_error()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(removal_error(error)),
    }
}

fn removal_error(error: io::Error) -> FeishuError {
    FeishuError::new(
        FeishuErrorKind::Unavailable,
        "could not confirm removal of the local bot configuration; refresh and retry deletion",
        true,
        None,
    )
    .with_source(error)
}
