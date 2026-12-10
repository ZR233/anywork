//! Current-only persisted codecs. Startup/import migrations converge here, never the reverse.
pub mod main;
pub mod profile;
pub mod profile_store;
pub mod store;

pub use main::{MainDocument, decode_main, main_schema_version};
pub use profile::{
    ProfileAcp, ProfileBinding, ProfileDocument, UserAgentProfile, decode_profile,
    profile_from_current, profile_schema_version, validate_profile_id, validate_user_profile,
    validate_user_profile_fields,
};
pub use profile_store::{
    ProfileSave, ProfileStoreError, ProfileTarget, SaveProfileError, UserProfileDocument,
    read_user_profile, save_profile,
};

pub const VERSION_KEY: &str = "schema_version";

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Convert the explicitly shared persisted representation at the domain boundary.
pub fn into_current<W: Serialize, D: for<'de> Deserialize<'de>>(wire: &W) -> Result<D> {
    toml::Value::try_from(wire)?.try_into().map_err(Into::into)
}

/// A schema recognized by the official startup maintainer, not by an ordinary reader.
#[derive(Debug, thiserror::Error)]
#[error("{entity} at {path} has historical schema {source_version:?} (current {target_version})")]
pub struct LegacyDocument {
    path: std::path::PathBuf,
    entity: &'static str,
    /// `None` identifies the historical unversioned Profile import.
    source_version: Option<u32>,
    target_version: u32,
}
