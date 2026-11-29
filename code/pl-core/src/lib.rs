//! Host-facing session interfaces and the native execution entry points.

#[cfg(test)]
extern crate self as pl_core;

pub mod chat;
pub use pl_agent_loop::{context, model, thread, tool, usage};

#[cfg(test)]
#[path = "../tests/support/timeline.rs"]
mod test_fixture_timeline;
