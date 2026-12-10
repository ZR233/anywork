//! Agent/Mode instruction sources, unified assembly, and model-context projection.
//!
//! Agent definitions and Mode instructions are recorded as separate sources inside one frozen
//! snapshot. Current readers only accept the current structure; `migration` is the single boundary
//! that interprets obsolete payloads during recovery.

mod assembler;
mod migration;
#[cfg(test)]
mod saved_representation_tests;
mod snapshot;
mod types;

pub use assembler::InstructionAssembler;
pub(crate) use assembler::{render_default_base, trim_agent_skill_guidance};
#[cfg(feature = "current-migration")]
pub(crate) use migration::saved_mode_instruction;
pub(crate) use migration::{discard_frozen_remote_project_documents, migrate_saved_representation};
pub(crate) use snapshot::{decode_snapshot, encode_snapshot};
pub(crate) use types::current_instruction_context;
pub use types::{
    AgentInstructionShape, InstructionAssemblyRequest, InstructionBlock, InstructionSnapshot,
    InstructionSource, InstructionSourceKind, ModeInstructionProfile,
};
pub(crate) use types::{SNAPSHOT_FORMAT, SNAPSHOT_VERSION};

pub(crate) const INSTRUCTIONS_EXTENSION: &str = "studio.instructions";

pub(crate) const PROJECT_INSTRUCTIONS_SOURCE: &str = "studio.project-instructions";
