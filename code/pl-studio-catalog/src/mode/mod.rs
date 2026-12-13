//! Thread 工作模式注册、编辑与持久化快照。

pub mod builtins;
mod editor;
mod manager;
mod registration;
pub mod registry;
mod snapshot;
pub use pl_studio_protocol::mode_types as types;

pub use crate::thread_mode_id::MODE_EXTENSION;
pub use crate::thread_mode_id::ThreadModeId;
pub use crate::workflow_tool::WorkflowPreviewSnapshot;
pub use builtins::{builtin_registration, register_builtins};
pub use editor::{
    mode_document_schema, preview_workflow, validate_mode_document, validate_mode_json,
};
pub use manager::{
    RegisteredThreadMode, ThreadModeManager, ThreadModeManagerError, ThreadModeRegistrySnapshot,
    ThreadModeSource, ThreadModeSourceId, ThreadModeSourceKind,
};
pub use registration::{
    StaticThreadModeRegistration, StaticWorkflowDefinition, StaticWorkflowState,
    StaticWorkflowTransition,
};
pub use registry::{RuntimeThreadModeRegistry, thread_mode_registry};
pub use types::*;

pub use snapshot::{
    SavedThreadMode, SavedThreadModeExt, decode_mode_snapshot, encode_mode_snapshot,
    migrate_mode_snapshot, presentation_mode, saved_registered_mode,
    workflow_binding_from_snapshot,
};
#[cfg(test)]
mod authoring_tests;
#[cfg(test)]
mod saved_snapshot_tests;
