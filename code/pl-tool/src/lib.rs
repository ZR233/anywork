//! Explicitly installed tools. Thread execution and lifecycle mechanisms belong to any-agent.

// Shared integration fixtures can also exercise crate-private transport leases.
#[cfg(test)]
extern crate self as pl_tool;

pub mod file_display;
pub mod image;
pub mod image_card;
pub mod image_generation;
pub mod mcp;
pub mod media;
pub mod session;

pub mod workspace;

pub mod binding;
pub mod finish_turn;
pub mod request_user_input;
pub use pl_tool_session_note as session_note;
pub mod todo;

fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .min(i64::MAX as u64) as i64
}

fn tool_error(tool: &str, error: impl std::fmt::Display) -> pl_protocol::PureError {
    pl_protocol::PureError::ToolExecutionFailed {
        tool: tool.to_owned(),
        error: error.to_string(),
    }
}

pub mod git;
pub mod lsp;

pub mod command;
pub mod exec;
pub mod execution;
pub mod execution_domain;
pub mod invocation;
pub mod remote;

pub mod container;
pub mod file;
pub mod shell;
pub mod workspace_file;

pub mod skill;

pub mod search;

pub mod approval;

pub mod environment;

pub use any_agent::control::{return_control_now, task_control, wait};

pub mod thread_catalog;

pub mod collaboration;

pub mod bots;

#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/support/helper.rs"]
mod test_fixture_helper;

pub mod lua;
#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/support/remote.rs"]
mod test_fixture_remote;
