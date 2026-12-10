//! Current persisted Studio configuration contracts. Independent of Studio Runtime and startup maintenance.

pub mod bot_credentials;
mod chatgpt;
pub mod credential;
pub mod credential_commit;
pub mod current_document;
pub mod desired;
pub mod document_wire;
pub mod toml_schema;

pub const STUDIO_CONFIG_FILE_NAME: &str = "config.toml";
pub const STUDIO_CONFIG_SCHEMA_VERSION: u32 = 36;
pub const DEFAULT_PROJECT_DOC_MAX_BYTES: usize = 65_536;
