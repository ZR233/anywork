//! Agent/Mode instruction sources, unified assembly, and model-context projection.
//!
//! Agent definitions and Mode instructions are recorded as separate sources inside one frozen
//! snapshot. Current readers only accept the current structure; `migration` is the single boundary
//! that interprets obsolete payloads during recovery.

mod assembler;
mod catalog;
#[cfg(test)]
mod catalog_tests;
mod migration;
#[cfg(test)]
mod saved_representation_tests;
mod snapshot;
mod types;

pub use assembler::InstructionAssembler;
pub use catalog::{
    AcpHostToolSlot, BackendKind, BuiltinRoleKey, InstructionCapabilities, InstructionCatalog,
    InstructionDocument, RoleGuidanceSlot, StandalonePurpose,
};
#[cfg(test)]
pub(crate) use catalog_tests::load_builtin_catalog;
#[cfg(feature = "current-migration")]
pub(crate) use migration::saved_mode_instruction;
pub(crate) use migration::{discard_frozen_remote_project_documents, migrate_saved_representation};
pub(crate) use snapshot::{decode_snapshot, encode_snapshot};
pub use types::{
    AgentInstructionShape, ExplicitBaseOverride, InstructionAssemblyRequest,
    InstructionBaseMetadata, InstructionBlock, InstructionSnapshot, InstructionSource,
    InstructionSourceKind, ModeInstructionProfile,
};
pub(crate) use types::{SNAPSHOT_FORMAT, SNAPSHOT_VERSION};
pub(crate) use types::{current_instruction_context, with_instruction_snapshot};

pub(crate) const INSTRUCTIONS_EXTENSION: &str = "studio.instructions";

pub(crate) const PROJECT_INSTRUCTIONS_SOURCE: &str = "studio.project-instructions";

/// Appends one complete instruction body with a canonical paragraph separator.
pub(crate) fn append_instruction(dst: &mut String, body: &str) {
    let body = body.trim();
    if body.is_empty() {
        return;
    }
    dst.truncate(dst.trim_end().len());
    if !dst.is_empty() {
        dst.push_str("\n\n");
    }
    dst.push_str(body);
}
