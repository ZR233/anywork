//! Validates a v2 TOML checkpoint and all its external bodies before migration.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::studio::storage::{
    coordinator::ThreadPersistenceCoordinator,
    legacy_checkpoint::{self, ThreadCheckpoint},
};

pub(super) struct LegacyCheckpointSource<'a> {
    pub(super) directory: &'a Path,
    pub(super) thread_id: &'a str,
    pub(super) coordinator: Option<&'a ThreadPersistenceCoordinator>,
}

impl LegacyCheckpointSource<'_> {
    /// Reads the replaced v2 TOML manifest for explicit recovery and layout-migration evidence.
    ///
    /// This verifies the source version, Thread identity and every external body before any caller
    /// can materialize `current.json` or create schema 24. It is never part of normal Current reads.
    pub(super) async fn read(&self) -> Result<Option<Box<ThreadCheckpoint>>> {
        let mut primary_error = None;
        for path in [self.path(), self.previous_path()] {
            let content = match tokio::fs::read_to_string(&path).await {
                Ok(content) => content,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let parsed = toml::from_str::<toml::Value>(&content)
                .with_context(|| format!("invalid Thread checkpoint {}", path.display()));
            if let Ok(value) = &parsed
                && let Some(version) = value.get("schemaVersion").and_then(toml::Value::as_integer)
            {
                ensure!(
                    (1..=i64::from(ThreadCheckpoint::SCHEMA_VERSION)).contains(&version),
                    "unsupported checkpoint schema {version}; source files preserved"
                );
            }
            let loaded = match parsed {
                Ok(value) => self.read_checkpoint(value).await,
                Err(error) => Err(error),
            };
            let checkpoint = match loaded {
                Ok(checkpoint) => checkpoint,
                Err(error) if path == self.path() => {
                    primary_error = Some(error);
                    continue;
                }
                Err(error) => return Err(primary_error.unwrap_or(error)),
            };
            ensure!(
                checkpoint.thread_id == self.thread_id,
                "Thread checkpoint belongs to another Thread"
            );
            if path == self.previous_path() {
                // 显式恢复诊断：回退到 `state.prev.toml` 是一次真实恢复，不是普通加载。只有
                // `state.toml` 缺失或不可解析时才会走到这里，因此必须留下可追溯的原因。
                let primary = primary_error.as_ref().map_or_else(
                    || "state.toml was missing".to_owned(),
                    std::string::ToString::to_string,
                );
                if let Some(coordinator) = self.coordinator {
                    coordinator.record_checkpoint_recovery(
                        self.thread_id,
                        format!("recovered the Thread checkpoint from state.prev.toml ({primary})"),
                    );
                }
                tracing::warn!(
                    thread_id = %self.thread_id,
                    recovered_from = %path.display(),
                    primary = %primary,
                    "recovered the Thread checkpoint from state.prev.toml"
                );
            }
            return Ok(Some(Box::new(checkpoint)));
        }
        match primary_error {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }

    /// Parses one checkpoint file and materializes every body it references.
    ///
    /// Externalized bodies are restored here, before the checkpoint is handed to any caller, so
    /// activation, the owner and the next model request always see the exact original bytes. A
    /// missing, corrupt or mismatchingly-targeted blob fails closed; it is never read as an empty
    /// body, and it never silently becomes a truncated model context.
    async fn read_checkpoint(&self, value: toml::Value) -> Result<ThreadCheckpoint> {
        let version = value
            .get("schemaVersion")
            .and_then(toml::Value::as_integer)
            .context("checkpoint schemaVersion is missing")?;
        let mut root = serde_json::to_value(&value)?;
        legacy_checkpoint::restore_tool_bodies(&mut root, self.directory).await?;
        if ThreadCheckpoint::is_legacy_schema(u32::try_from(version)?) {
            let mut legacy = legacy_checkpoint::LegacyThreadCheckpoint::decode_value(root)?;
            // Even bodies discarded by the new layout are checked before accepting the old manifest.
            for entry in legacy.dropped_attempt_bodies() {
                let bytes = tokio::fs::read(entry.reference.path_in(self.directory)?).await?;
                entry.reference.verify(&bytes)?;
            }
            while let Some(entry) = legacy.pending_body().cloned() {
                let bytes = tokio::fs::read(entry.reference.path_in(self.directory)?).await?;
                legacy.materialize_body(&entry.reference, &bytes)?;
            }
            let route = self.legacy_route(&value).await?;
            let mut checkpoint = legacy.into_current()?;
            if !checkpoint
                .state
                .extensions
                .contains_key(crate::studio::model_route::MODEL_ROUTE_EXTENSION)
                && let Some(route) = route
            {
                checkpoint.state.extension_sequence = checkpoint
                    .state
                    .extension_sequence
                    .checked_add(1)
                    .context("legacy extension sequence exhausted")?;
                checkpoint.state.extensions.insert(
                    crate::studio::model_route::MODEL_ROUTE_EXTENSION.into(),
                    any_agent::thread::extensions::ExtensionRecord {
                        revision: checkpoint.state.extension_sequence,
                        payload: crate::studio::model_route::encode(&route.into())?,
                    },
                );
            }
            crate::context_preparation::migrate_checkpoint_sources(&mut checkpoint)?;
            return Ok(checkpoint);
        }
        let (mut checkpoint, _) = ThreadCheckpoint::decode_history_upgrade(root)?;
        while let Some(entry) = checkpoint.pending_body().cloned() {
            let blob = entry.reference.path_in(self.directory)?;
            let bytes = tokio::fs::read(&blob).await.with_context(|| {
                format!(
                    "checkpoint body {} is missing for Thread {}",
                    entry.reference.digest(),
                    self.thread_id
                )
            })?;
            checkpoint
                .materialize_body(&entry.reference, &bytes)
                .map_err(|error| {
                    anyhow::anyhow!(
                        "checkpoint body {} is unusable for Thread {}: {error}",
                        entry.reference.digest(),
                        self.thread_id
                    )
                })?;
        }
        Ok(checkpoint)
    }

    /// Preserve the selected model at the migration boundary without retaining tool schemas.
    async fn legacy_route(
        &self,
        value: &toml::Value,
    ) -> Result<Option<pl_model::config::ModelRouteConfig>> {
        let root = serde_json::to_value(value)?;
        let Some(attempts) = root
            .get("state")
            .and_then(|state| state.get("attempts"))
            .and_then(serde_json::Value::as_array)
        else {
            return Ok(None);
        };
        for (index, attempt) in attempts.iter().enumerate().rev() {
            let Some(metadata) = attempt
                .get("requestMetadata")
                .filter(|value| !value.is_null())
            else {
                continue;
            };
            let mut payload: any_agent::context::OpaquePayload =
                serde_json::from_value(metadata.clone())?;
            if payload.format() != "pl.model.prepared-request" {
                continue;
            }
            if let Some(entries) = root
                .get("externalBodies")
                .and_then(serde_json::Value::as_array)
            {
                for entry in entries {
                    if let Ok(entry) = serde_json::from_value::<
                        legacy_checkpoint::LegacyCheckpointExternalBody,
                    >(entry.clone())
                        && matches!(entry.slot, legacy_checkpoint::LegacyCheckpointBodySlot::AttemptMetadata { attempt_index } if attempt_index == index)
                    {
                        let bytes =
                            tokio::fs::read(entry.reference.path_in(self.directory)?).await?;
                        entry.reference.verify(&bytes)?;
                        payload = any_agent::context::OpaquePayload::new(
                            payload.format(),
                            payload.version(),
                            String::from_utf8(bytes)?,
                        )?;
                    }
                }
            }
            // Metadata belongs to the old manifest and may be externalized. Upgrade only after
            // restoring and verifying those bytes, before entering the current-only reader.
            if let Some(current) = pl_model::runtime::migration::migrate_payload(&payload)? {
                payload = current;
            }
            let receipt = pl_model::runtime::model_request_receipt(&payload)?;
            return Ok(Some(pl_model::config::ModelRouteConfig {
                account_id: pl_model::config::AccountId::new(receipt.binding.account_id)?,
                model_id: receipt.binding.model_id,
                effort: receipt
                    .reasoning
                    .and_then(|reasoning| reasoning.effort)
                    .map(pl_model::config::ReasoningEffort::new),
            }));
        }
        Ok(None)
    }

    fn path(&self) -> PathBuf {
        self.directory.join("state.toml")
    }

    fn previous_path(&self) -> PathBuf {
        self.directory.join("state.prev.toml")
    }
}
