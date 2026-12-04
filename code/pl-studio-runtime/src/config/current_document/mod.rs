//! Current-only persisted codecs. Startup/import migrations converge here, never the reverse.
mod main;
pub(in crate::config) mod profile;

pub(super) use main::{MainDocument, decode_main, main_schema_version};
pub(super) use profile::{ProfileDocument, decode_profile, profile_schema_version};

pub(super) const VERSION_KEY: &str = "schema_version";

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Convert the explicitly shared persisted representation at the domain boundary.
pub(super) fn into_current<W: Serialize, D: for<'de> Deserialize<'de>>(wire: &W) -> Result<D> {
    toml::Value::try_from(wire)?.try_into().map_err(Into::into)
}
