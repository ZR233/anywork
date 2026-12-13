//! Freezes model inputs, refreshes context facts, and prepares compaction candidates.
mod capabilities;
mod compaction;
mod facts;
mod instructions;
mod mode_workflow;
mod targets;

pub(crate) use capabilities::added_skills;
pub(crate) use compaction::{LATEST_RECEIPT, preparer, replay_model_key};
pub(crate) use instructions::{decode_instruction_binding, instruction_binding};

#[cfg(test)]
mod instruction_normalization_tests;
