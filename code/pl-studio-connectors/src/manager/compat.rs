//! Host-assembled compatibility entry for historical bot documents, journals and state.
//!
//! The connector owner reads and writes the current configuration format; recognizing
//! older documents, re-encoding a recognized rollback and decoding retained legacy state
//! stay with the host's migration owner.
use crate::bot_config::BotConfigFile;
use crate::bot_store::BotStateStore;
use crate::platforms::feishu::protocol::error::FeishuError;
use std::path::{Path, PathBuf};

/// The existing migration entry points the connector owner calls instead of owning.
#[derive(Clone, Copy)]
pub struct BotCompatibility {
    try_load_config: fn(&Path) -> Result<Option<BotConfigFile>, FeishuError>,
    load_config: fn(&Path) -> Result<BotConfigFile, FeishuError>,
    save_recognized_config: fn(&Path, &BotConfigFile) -> Result<(), FeishuError>,
    encode_config_snapshot: fn(&BotConfigFile) -> Result<serde_json::Value, FeishuError>,
    decode_config_snapshot: fn(&Path, serde_json::Value) -> Result<BotConfigFile, FeishuError>,
    bot_store: fn(PathBuf) -> BotStateStore,
}

impl BotCompatibility {
    pub fn new(
        try_load_config: fn(&Path) -> Result<Option<BotConfigFile>, FeishuError>,
        load_config: fn(&Path) -> Result<BotConfigFile, FeishuError>,
        save_recognized_config: fn(&Path, &BotConfigFile) -> Result<(), FeishuError>,
        encode_config_snapshot: fn(&BotConfigFile) -> Result<serde_json::Value, FeishuError>,
        decode_config_snapshot: fn(&Path, serde_json::Value) -> Result<BotConfigFile, FeishuError>,
        bot_store: fn(PathBuf) -> BotStateStore,
    ) -> Self {
        Self {
            try_load_config,
            load_config,
            save_recognized_config,
            encode_config_snapshot,
            decode_config_snapshot,
            bot_store,
        }
    }

    pub fn try_load_config(&self, path: &Path) -> Result<Option<BotConfigFile>, FeishuError> {
        (self.try_load_config)(path)
    }

    pub fn load_config(&self, path: &Path) -> Result<BotConfigFile, FeishuError> {
        (self.load_config)(path)
    }

    pub fn save_recognized_config(
        &self,
        path: &Path,
        config: &BotConfigFile,
    ) -> Result<(), FeishuError> {
        (self.save_recognized_config)(path, config)
    }

    pub fn encode_config_snapshot(
        &self,
        config: &BotConfigFile,
    ) -> Result<serde_json::Value, FeishuError> {
        (self.encode_config_snapshot)(config)
    }

    pub fn decode_config_snapshot(
        &self,
        path: &Path,
        value: serde_json::Value,
    ) -> Result<BotConfigFile, FeishuError> {
        (self.decode_config_snapshot)(path, value)
    }

    pub fn bot_store(&self, path: PathBuf) -> BotStateStore {
        (self.bot_store)(path)
    }
}
