//! Single-owner Tokio execution and the logical model, tool and context contracts.
//!
//! Hosts supply concrete model sessions, tool implementations and durable record ports.

pub mod context;
mod error_record;
pub mod model;
pub mod thread;
mod time;
pub mod tool;
pub mod usage;
