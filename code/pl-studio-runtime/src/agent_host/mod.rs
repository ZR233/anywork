//! Native agent components shared by product hosts.

pub(crate) mod current_file;
pub(crate) mod current_writer;
mod model;
pub(crate) mod native_session_import;
pub(crate) mod session;
pub(crate) mod tools;

pub(crate) use model::configured_model;
