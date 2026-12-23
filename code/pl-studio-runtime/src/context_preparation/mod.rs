//! Freezes model inputs, refreshes context facts, and prepares compaction candidates.
mod capabilities;
mod checkpoint_recovery;
mod compaction;
mod facts;
mod instructions;
mod mode_workflow;
mod targets;

pub(crate) use capabilities::{
    McpCapabilityIndex, added_skills, format_acp_capability_index, query_lsp_languages,
    update_ready_lsp_languages,
};
pub(crate) use checkpoint_recovery::{CheckpointHistory, contains_checkpoint};
#[cfg(test)]
pub(crate) use compaction::preparer;
pub(crate) use compaction::preparer_with_history;
pub(crate) use instructions::{decode_instruction_binding, instruction_binding};

#[cfg(test)]
mod instruction_normalization_tests;
