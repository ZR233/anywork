//! 配置域 `ThreadModeRegistry` 端口的标准实现。

use std::sync::Arc;

use pl_studio_config::ports::ThreadModeRegistry;
use pl_studio_protocol::mode_types::{
    ThreadModeCatalogSnapshot, ThreadModeDefinition, ThreadModeDescriptor, ThreadModeDocument,
    ThreadModeValidationIssue, ThreadModeValidationResult,
};
use pl_studio_protocol::thread_mode_id::ThreadModeId;

use crate::instruction::InstructionCatalog;
use crate::mode::{
    ThreadModeManager, ThreadModeSource, ThreadModeSourceId, ThreadModeSourceKind, builtins,
    validate_mode_document, validate_mode_json,
};

/// Thread Mode 注册表端口的实现。
///
/// 注册表与文档校验由工作模式领域持有；配置域只经端口发布用户 Mode 文档并读取
/// 已发布目录，不搬运工作流编译，也不复制注册表状态。
pub struct RuntimeThreadModeRegistry {
    manager: ThreadModeManager,
    instructions: Arc<InstructionCatalog>,
}

impl RuntimeThreadModeRegistry {
    pub fn new(manager: ThreadModeManager, instructions: Arc<InstructionCatalog>) -> Self {
        Self {
            manager,
            instructions,
        }
    }
}

impl ThreadModeRegistry for RuntimeThreadModeRegistry {
    fn register_builtins(&self) -> anyhow::Result<()> {
        builtins::register_builtins(&self.manager, &self.instructions)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    fn catalog(&self) -> ThreadModeCatalogSnapshot {
        self.manager.snapshot().catalog().clone()
    }

    fn descriptor(&self, mode_id: &ThreadModeId) -> Option<ThreadModeDescriptor> {
        self.manager
            .snapshot()
            .mode(mode_id)
            .map(|mode| mode.descriptor().clone())
    }

    fn definition(&self, mode_id: &ThreadModeId) -> Option<ThreadModeDefinition> {
        self.manager
            .snapshot()
            .mode(mode_id)
            .map(|mode| mode.definition().clone())
    }

    fn replace_user_modes(
        &self,
        source_id: &str,
        definitions: Vec<ThreadModeDefinition>,
    ) -> anyhow::Result<()> {
        let source_id = ThreadModeSourceId::new(source_id)?;
        self.manager
            .replace_source(
                ThreadModeSource {
                    id: source_id,
                    kind: ThreadModeSourceKind::External,
                },
                definitions,
            )
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(())
    }

    fn remove_user_modes(&self, source_id: &str) -> anyhow::Result<()> {
        let source_id = ThreadModeSourceId::new(source_id)?;
        self.manager.remove_source(&source_id);
        Ok(())
    }

    fn validate_document(
        &self,
        document: ThreadModeDocument,
    ) -> std::result::Result<ThreadModeDocument, Vec<ThreadModeValidationIssue>> {
        validate_mode_document(document)
    }

    fn validate_json(&self, json: &str) -> ThreadModeValidationResult {
        validate_mode_json(json)
    }
}

/// 实例级 Thread Mode 注册表端口。
pub fn thread_mode_registry(
    manager: ThreadModeManager,
    instructions: Arc<InstructionCatalog>,
) -> Arc<dyn ThreadModeRegistry> {
    Arc::new(RuntimeThreadModeRegistry::new(manager, instructions))
}
