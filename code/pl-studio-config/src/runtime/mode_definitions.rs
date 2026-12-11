//! File-backed Thread Mode definitions owned by the configuration runtime.

use crate::mode_document::{
    MAX_MODE_DOCUMENT_BYTES, MAX_USER_MODES, ModeFileChange, StaleModeRevision, document_revision,
    load as load_mode_documents,
};
use pl_studio_protocol::mode_types::{
    ThreadModeCatalogSnapshot, ThreadModeDefinitionSnapshot, ThreadModeDocument,
    ThreadModeValidationIssue,
};
use pl_studio_protocol::thread_mode_id::ThreadModeId;
use std::collections::BTreeMap;

use crate::ports::ThreadModeRegistry;
use crate::{ConfigPaths, ConfigRuntimeError, PureError, StudioError, StudioErrorCode};
use anyhow::{Context, Result};

use super::ConfigRuntime;

const USER_MODE_SOURCE_ID: &str = "studio.user-modes";

/// One successful Mode command before the transport builds its owner receipt.
pub struct ModeDefinitionCommandOutcome {
    pub changed: bool,
    pub catalog: ThreadModeCatalogSnapshot,
    pub definition: Option<ThreadModeDefinitionSnapshot>,
}

pub fn initialize(
    paths: &ConfigPaths,
    modes: &dyn ThreadModeRegistry,
) -> Result<BTreeMap<ThreadModeId, ThreadModeDocument>> {
    modes.register_builtins().map_err(|error| {
        PureError::ConfigError(format!("failed to register built-in Thread Modes: {error}"))
    })?;
    let documents = load_documents(paths, modes)?;
    publish_documents(modes, &documents)?;
    Ok(documents)
}

impl ConfigRuntime {
    pub fn subscribe_thread_modes(&self) -> tokio::sync::watch::Receiver<()> {
        self.mode_updates.subscribe()
    }

    pub fn read_thread_mode_catalog(&self) -> ThreadModeCatalogSnapshot {
        self.modes.catalog()
    }

    pub fn read_thread_mode_definition(
        &self,
        mode_id: &ThreadModeId,
    ) -> Result<ThreadModeDefinitionSnapshot> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| mode_config_error("ConfigRuntime command lock is poisoned"))?;
        let descriptor = self
            .modes
            .descriptor(mode_id)
            .ok_or_else(|| thread_mode_not_found(mode_id))?;
        let definition = self
            .modes
            .definition(mode_id)
            .ok_or_else(|| thread_mode_not_found(mode_id))?;
        let document = if descriptor.read_only {
            ThreadModeDocument::from_parts(definition, Default::default())
        } else {
            self.mode_documents
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(mode_id)
                .cloned()
                .ok_or_else(|| thread_mode_not_found(mode_id))?
        };
        Ok(ThreadModeDefinitionSnapshot {
            revision: document_revision(&document)?,
            document,
            read_only: descriptor.read_only,
        })
    }

    pub fn save_thread_mode_definition(
        &self,
        expected_revision: u64,
        document: ThreadModeDocument,
    ) -> Result<ModeDefinitionCommandOutcome> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| mode_config_error("ConfigRuntime command lock is poisoned"))?;
        self.ensure_mode_command_open()?;
        let mode_id = document.id.clone();
        if self
            .modes
            .descriptor(&mode_id)
            .is_some_and(|descriptor| descriptor.read_only)
        {
            return Err(StudioError::new(
                StudioErrorCode::PermissionDenied,
                format!("Thread Mode `{mode_id}` is built in and read-only"),
                false,
            )
            .into());
        }
        let canonical = self
            .modes
            .validate_document(document)
            .map_err(validation_error)?;
        let mut documents = self
            .mode_documents
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let creating = !documents.contains_key(&mode_id);
        if creating && documents.len() >= MAX_USER_MODES {
            return Err(mode_config_error(format!(
                "at most {MAX_USER_MODES} user Thread Modes are supported"
            )));
        }
        let unchanged = documents.get(&mode_id) == Some(&canonical);
        documents.insert(mode_id.clone(), canonical.clone());
        let bytes = serde_json::to_vec_pretty(&canonical)
            .context("failed to serialize Thread Mode document")?;
        if bytes.len() > MAX_MODE_DOCUMENT_BYTES {
            return Err(mode_config_error(format!(
                "Thread Mode document exceeds the {MAX_MODE_DOCUMENT_BYTES} byte limit"
            )));
        }
        // 文档修订核对与原子写入由配置所有者完成；发布失败时恢复原文件。
        let change = mode_file_result(ModeFileChange::replace(
            &self.store.paths().modes_dir(),
            &mode_id,
            expected_revision,
            &bytes,
            &|json| self.modes.validate_json(json),
        ))?;
        if unchanged {
            return Ok(ModeDefinitionCommandOutcome {
                changed: false,
                catalog: self.modes.catalog(),
                definition: Some(ThreadModeDefinitionSnapshot {
                    revision: document_revision(&canonical)?,
                    document: canonical,
                    read_only: false,
                }),
            });
        }
        if let Err(error) = self.replace_user_modes(&documents) {
            if let Err(restore) = change.restore() {
                return Err(restore.context(format!(
                    "failed to restore Thread Mode file after publish error: {error}"
                )));
            }
            return Err(error);
        }
        *self
            .mode_documents
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = documents;
        let catalog = self.modes.catalog();
        Ok(ModeDefinitionCommandOutcome {
            changed: true,
            definition: Some(ThreadModeDefinitionSnapshot {
                revision: document_revision(&canonical)?,
                document: canonical,
                read_only: false,
            }),
            catalog,
        })
    }

    pub fn delete_thread_mode_definition(
        &self,
        expected_revision: u64,
        mode_id: &ThreadModeId,
    ) -> Result<ModeDefinitionCommandOutcome> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| mode_config_error("ConfigRuntime command lock is poisoned"))?;
        self.ensure_mode_command_open()?;
        let descriptor = self
            .modes
            .descriptor(mode_id)
            .ok_or_else(|| thread_mode_not_found(mode_id))?;
        if descriptor.read_only {
            return Err(StudioError::new(
                StudioErrorCode::PermissionDenied,
                format!("Thread Mode `{mode_id}` is built in and read-only"),
                false,
            )
            .into());
        }
        let mut documents = self
            .mode_documents
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if documents.remove(mode_id).is_none() {
            return Err(thread_mode_not_found(mode_id));
        }
        let change = mode_file_result(ModeFileChange::remove(
            &self.store.paths().modes_dir(),
            mode_id,
            expected_revision,
            &|json| self.modes.validate_json(json),
        ))?;
        if let Err(error) = self.replace_user_modes(&documents) {
            if let Err(restore) = change.restore() {
                return Err(restore.context(format!(
                    "failed to restore Thread Mode file after publish error: {error}"
                )));
            }
            return Err(error);
        }
        *self
            .mode_documents
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = documents;
        Ok(ModeDefinitionCommandOutcome {
            changed: true,
            catalog: self.modes.catalog(),
            definition: None,
        })
    }

    pub fn reload_thread_mode_definitions(
        &self,
        expected_revision: u64,
    ) -> Result<ModeDefinitionCommandOutcome> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| mode_config_error("ConfigRuntime command lock is poisoned"))?;
        self.ensure_mode_command_open()?;
        let current_catalog = self.modes.catalog();
        ensure_mode_revision(expected_revision, current_catalog.revision)?;
        // Decode and fully validate every file before changing either the
        // published manager or the editor-document cache.
        let documents = load_documents(self.store.paths(), self.modes.as_ref())?;
        let unchanged = *self
            .mode_documents
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            == documents;
        if unchanged {
            return Ok(ModeDefinitionCommandOutcome {
                changed: false,
                catalog: current_catalog,
                definition: None,
            });
        }
        self.replace_user_modes(&documents)?;
        *self
            .mode_documents
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = documents;
        Ok(ModeDefinitionCommandOutcome {
            changed: true,
            catalog: self.modes.catalog(),
            definition: None,
        })
    }

    fn ensure_mode_command_open(&self) -> Result<()> {
        self.store.paths().ensure_user_configuration()?;
        let state = self
            .state
            .read()
            .map_err(|_| mode_config_error("ConfigRuntime state lock is poisoned"))?;
        if state.closing {
            return Err(mode_config_error("configuration owner is closing"));
        }
        Ok(())
    }

    fn replace_user_modes(
        &self,
        documents: &BTreeMap<ThreadModeId, ThreadModeDocument>,
    ) -> Result<()> {
        publish_documents(self.modes.as_ref(), documents)?;
        self.mode_updates.send_replace(());
        Ok(())
    }
}

fn publish_documents(
    modes: &dyn ThreadModeRegistry,
    documents: &BTreeMap<ThreadModeId, ThreadModeDocument>,
) -> Result<()> {
    if documents.is_empty() {
        modes.remove_user_modes(USER_MODE_SOURCE_ID)?;
        return Ok(());
    }
    modes
        .replace_user_modes(
            USER_MODE_SOURCE_ID,
            documents
                .values()
                .map(|document| document.clone().into_parts().0)
                .collect(),
        )
        .context("failed to publish user Thread Modes")?;
    Ok(())
}

/// 瞬态运行没有用户配置目录，不读取任何 Mode 文档。
fn load_documents(
    paths: &ConfigPaths,
    modes: &dyn ThreadModeRegistry,
) -> Result<BTreeMap<ThreadModeId, ThreadModeDocument>> {
    if !paths.reads_user_configuration() {
        return Ok(BTreeMap::new());
    }
    mode_file_result(load_mode_documents(&paths.modes_dir(), &|json| {
        modes.validate_json(json)
    }))
}

/// 配置所有者报告的文档修订冲突沿原 `StaleRevision` 类别返回，供错误映射识别。
fn mode_file_result<T>(result: Result<T>) -> Result<T> {
    result.map_err(|error| match error.downcast::<StaleModeRevision>() {
        Ok(stale) => anyhow::Error::new(ConfigRuntimeError::StaleRevision {
            expected: stale.expected,
            actual: stale.actual,
        }),
        Err(error) => error,
    })
}

/// 注册表目录修订只用于观察已应用定义；重载命令核对该修订。
fn ensure_mode_revision(expected: u64, actual: u64) -> Result<()> {
    if expected == actual {
        return Ok(());
    }
    Err(anyhow::Error::new(ConfigRuntimeError::StaleRevision {
        expected,
        actual,
    }))
}

fn validation_error(issues: Vec<ThreadModeValidationIssue>) -> anyhow::Error {
    StudioError::new(
        StudioErrorCode::InvalidArgument,
        "Thread Mode definition is invalid",
        false,
    )
    .with_details(serde_json::json!({ "issues": issues }))
    .into()
}

fn thread_mode_not_found(mode_id: &ThreadModeId) -> anyhow::Error {
    StudioError::new(
        StudioErrorCode::NotFound,
        format!("Thread Mode `{mode_id}` was not found"),
        false,
    )
    .into()
}

fn mode_config_error(message: impl Into<String>) -> anyhow::Error {
    crate::PureError::ConfigError(message.into()).into()
}
