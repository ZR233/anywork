//! Prompt admission, execution controls, and interaction handling for Threads.

#[cfg(test)]
mod activation;
mod control;
mod handover;
mod interaction;
mod submit;
pub(in crate::studio::runtime) use submit::NativePromptAdapter;

pub(in crate::studio::runtime) use control::{UserThreadAction, ensure_thread_not_archived};
