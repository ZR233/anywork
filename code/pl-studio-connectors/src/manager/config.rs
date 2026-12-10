//! Current bot configuration owned by this crate.
//!
//! Historical documents, the retained legacy state and their rollback encodings are
//! recognized only through the host-assembled [`super::compat::BotCompatibility`].
pub use crate::bot_config::{
    BOT_CONFIG_SCHEMA_VERSION, BotConfigFile, save_current_config, validate_app_id,
    validate_bot_id,
};
