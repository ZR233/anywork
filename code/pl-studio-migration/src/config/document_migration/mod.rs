//! Startup/import-only frozen formats and forward conversions. Current codecs live in `current_document`.
#[cfg(feature = "config-document-migration")]
mod account;
mod billing;
mod catalog;
#[cfg(feature = "config-document-migration")]
pub(crate) mod chatgpt;
#[cfg(feature = "config-document-migration")]
mod legacy_document;
#[cfg(feature = "config-document-migration")]
mod main;
#[cfg(feature = "config-document-migration")]
mod profile;
pub mod wire;

#[cfg(feature = "config-document-migration")]
pub use main::load_main;
#[cfg(feature = "config-document-migration")]
pub use profile::load_profile;

#[cfg(feature = "config-document-migration")]
use anyhow::{Result, ensure};

/// An alias pair is resolved during DTO decoding, before an infallible migration runs.
#[cfg(feature = "config-document-migration")]
fn identity<T: PartialEq>(old: Option<T>, new: Option<T>, field: &str) -> Result<T> {
    match (old, new) {
        (Some(old), Some(new)) => {
            ensure!(old == new, "conflicting historical {field} identities");
            Ok(new)
        }
        (Some(value), None) | (None, Some(value)) => Ok(value),
        (None, None) => anyhow::bail!("missing {field} identity"),
    }
}

pub fn migrate_cached_model(value: serde_json::Value) -> anyhow::Result<serde_json::Value> {
    if value.get("base").is_some() {
        return catalog::upgrade_cached(value);
    }
    let legacy: wire::ModelInfo = serde_json::from_value(value)?;
    let observation = legacy.observation.clone();
    let binding = serde_json::to_value(&legacy.binding)?;
    let mut next = serde_json::to_value(wire::ModelDeclaration34::from(legacy))?;
    next["extra"]["binding"] = binding;
    billing::migrate_model_price(
        next["extra"].as_object_mut().expect("model extra map"),
        pl_model::model::TariffSourceKind::ProviderDiscovery,
    )?;
    if let Some(observation) = observation {
        next["observation"] = serde_json::to_value(observation)?;
    }
    catalog::upgrade_cached(next)
}
