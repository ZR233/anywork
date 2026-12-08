//! Shared infrastructure for external conversation connectors.

pub(crate) mod manager;
pub(crate) use pl_studio_connectors::{platforms, port, types};
pub(crate) mod session;
pub(crate) mod state_file;
