//! openai model protocol.

pub mod images;

pub mod search;

mod models;
pub use models::bundled_definition;

pub mod endpoint;

pub mod adapter;
mod error;

pub use pl_model_openai_wire::catalog;
