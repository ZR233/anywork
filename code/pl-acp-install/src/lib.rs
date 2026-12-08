#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::module_name_repetitions
)]

pub mod acp_ops;
pub mod admission;
pub mod archive;
pub mod download;
pub mod mapping;
pub mod operation;
pub mod paths;
#[cfg(unix)]
pub mod permissions;
pub mod prepare;
pub mod progress;
pub mod registry;
pub mod source;

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub use admission::{AcpInstallAcceptance, AcpInstallRuntime};
pub use prepare::{PrepareFailure, VerifiedInstall, verified_install};
pub use source::{
    MINIMUM_SUPPORTED_VERSION, SUPPORTED_VERSION_RANGE,
    availability as automatic_install_availability,
};

pub trait AcpInstallHost: Send + Sync {
    fn home(&self) -> PathBuf;
    fn acp_servers_root(&self) -> PathBuf;
    fn publish_install_state(
        &self,
        snapshot: &mut dyn FnMut() -> pl_studio_protocol::AcpInstallSnapshot,
    );
    fn installation_ready(&self, provider: pl_studio_protocol::AcpProvider, version: &str);
}

pub(crate) fn unix_seconds() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs()),
    )
    .unwrap_or(i64::MAX)
}

pub(crate) fn canonical_json_hash(value: &serde_json::Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    any_agent::context::content_hash(value.to_string().as_bytes())
}

pub(crate) fn is_sha256_hex(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
