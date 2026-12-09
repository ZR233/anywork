use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotCredentialRefKind {
    System,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCredentialRef {
    pub kind: BotCredentialRefKind,
    pub version: String,
}

impl BotCredentialRef {
    pub fn system(version: impl Into<String>) -> Self {
        Self {
            kind: BotCredentialRefKind::System,
            version: version.into(),
        }
    }

    pub fn session(version: impl Into<String>) -> Self {
        Self {
            kind: BotCredentialRefKind::Session,
            version: version.into(),
        }
    }
}
