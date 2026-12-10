//! Physical directories resolved by the product storage owner for Bot execution.
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotDirectories {
    home: PathBuf,
    bots_root: PathBuf,
}

impl BotDirectories {
    pub fn new(home: PathBuf, bots_root: PathBuf) -> Self {
        Self { home, bots_root }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn bots_dir(&self) -> PathBuf {
        self.bots_root.clone()
    }

    /// The caller must validate the bot identity before addressing its directory.
    pub fn bot_dir(&self, bot_id: &str) -> PathBuf {
        self.bots_root.join(bot_id)
    }
}
