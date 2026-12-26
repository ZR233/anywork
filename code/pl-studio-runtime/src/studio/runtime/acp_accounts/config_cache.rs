use std::{collections::BTreeSet, fs, time::SystemTime};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{AcpConfigSnapshot, config::AcpServiceDefinition, studio::paths::StudioPaths};

const SCHEMA_VERSION: u32 = 1;
pub(super) const FRESH_SECONDS: i64 = 24 * 60 * 60;
pub(super) const MODEL_FRESH_SECONDS: i64 = 30 * FRESH_SECONDS;
pub(super) const FAILURE_BACKOFF_SECONDS: i64 = 30;

/// The persisted launch identity contains only file metadata. The current
/// on-disk definition is compared with the frozen launch in memory, without
/// storing its contents or a digest of its environment or arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct LaunchStamp {
    len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    #[cfg(unix)]
    file_identity: (u64, u64, i64, i64),
}

impl LaunchStamp {
    fn from_metadata(metadata: fs::Metadata) -> Result<Self> {
        ensure!(
            metadata.is_file() && !metadata.is_symlink(),
            "ACP definition is not a regular file"
        );
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            created: metadata.created().ok(),
            #[cfg(unix)]
            file_identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

pub(super) fn launch_stamp(
    paths: &StudioPaths,
    definition: &AcpServiceDefinition,
) -> Result<LaunchStamp> {
    let path = paths
        .config_paths()
        .acp_dir()
        .join(format!("{}.toml", definition.id));
    pl_tool::workspace::path_safety::validate_existing_path(paths.home(), &path)?;
    let before = LaunchStamp::from_metadata(fs::symlink_metadata(&path)?)?;
    let current = AcpServiceDefinition::decode(&fs::read_to_string(&path)?, &definition.id)?;
    let after = LaunchStamp::from_metadata(fs::symlink_metadata(&path)?)?;
    ensure!(
        before == after
            && current.enabled
            && current.launch == definition.launch
            && current.env == definition.env,
        "ACP launch changed while its cache identity was read"
    );
    Ok(after)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CacheDocument {
    schema_version: u32,
    auth_generation: u64,
    configuration: Option<CachedConfiguration>,
    probe_ids: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CachedConfiguration {
    launch_fingerprint: LaunchStamp,
    #[serde(default)]
    installation_id: Option<String>,
    #[serde(default)]
    stale: bool,
    observation: ConfigurationObservation,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ConfigurationObservation {
    pub(super) observation_id: uuid::Uuid,
    pub(super) snapshot: AcpConfigSnapshot,
    /// An explicit refresh can join another live probe, not a simultaneous
    /// restoration of an older persisted observation.
    #[serde(skip)]
    pub(super) probe_generation: Option<u64>,
    /// `None` is a pre-model-observation cache entry. `Some([])` is a valid
    /// observation without legacy evidence, even when there are no models.
    /// Selectable values remain in `snapshot.config_options`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) legacy_available_models: Option<Vec<String>>,
}

impl ConfigurationObservation {
    pub(super) fn is_fresh_at(&self, now: i64, lifetime: i64) -> bool {
        (0..lifetime).contains(&now.saturating_sub(self.snapshot.fetched_at))
    }

    pub(super) fn models_are_fresh_at(&self, now: i64) -> bool {
        self.legacy_available_models.is_some() && self.is_fresh_at(now, MODEL_FRESH_SECONDS)
    }
}

impl Default for CacheDocument {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            auth_generation: 0,
            configuration: None,
            probe_ids: BTreeSet::new(),
        }
    }
}

fn load(paths: &StudioPaths, account_id: &str) -> Result<CacheDocument> {
    let path = paths.acp_config_cache_file(account_id)?;
    pl_tool::workspace::path_safety::validate_path_for_write(paths.home(), &path)?;
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CacheDocument::default());
        }
        Err(error) => return Err(error.into()),
    };
    let value: CacheDocument =
        serde_json::from_slice(&bytes).context("invalid ACP configuration cache document")?;
    ensure!(
        value.schema_version == SCHEMA_VERSION,
        "unknown ACP cache schema"
    );
    Ok(value)
}

fn save(paths: &StudioPaths, account_id: &str, document: &CacheDocument) -> Result<()> {
    let path = paths.acp_config_cache_file(account_id)?;
    pl_tool::workspace::path_safety::validate_path_for_write(paths.home(), &path)?;
    fs::create_dir_all(path.parent().context("ACP cache has no parent")?)?;
    pl_tool::workspace::write_file_atomically_in_existing_directory(
        &path,
        &serde_json::to_vec(document)?,
    )?;
    Ok(())
}

pub(super) fn restore(
    paths: &StudioPaths,
    definition: &AcpServiceDefinition,
    revision: u64,
    installation_id: Option<String>,
) -> Result<Option<(ConfigurationObservation, bool)>> {
    let stamp = launch_stamp(paths, definition)?;
    Ok(load(paths, &definition.id)?
        .configuration
        .filter(|cached| {
            cached.launch_fingerprint == stamp
                && cached.installation_id == installation_id
                && cached.observation.snapshot.account_id == definition.id
        })
        .map(|mut cached| {
            cached.observation.snapshot.connection_revision = revision;
            (cached.observation, cached.stale)
        }))
}

pub(super) fn record(
    paths: &StudioPaths,
    definition: &AcpServiceDefinition,
    stamp: Option<LaunchStamp>,
    installation_id: Option<String>,
    probe_id: String,
    observation: Option<ConfigurationObservation>,
) -> Result<()> {
    let mut document = load(paths, &definition.id).unwrap_or_default();
    document.probe_ids.insert(probe_id);
    if let Some(observation) = observation
        && let Some(stamp) = stamp
        && launch_stamp(paths, definition).is_ok_and(|current| current == stamp)
    {
        document.configuration = Some(CachedConfiguration {
            launch_fingerprint: stamp,
            installation_id,
            stale: false,
            observation,
        });
    }
    save(paths, &definition.id, &document)
}

pub(super) fn expire(
    paths: &StudioPaths,
    definition: &AcpServiceDefinition,
    observation_id: uuid::Uuid,
) -> Result<()> {
    let stamp = launch_stamp(paths, definition)?;
    let mut document = load(paths, &definition.id)?;
    if let Some(cached) = &mut document.configuration
        && cached.launch_fingerprint == stamp
        && cached.observation.observation_id == observation_id
    {
        cached.stale = true;
        save(paths, &definition.id, &document)?;
    }
    Ok(())
}

pub(super) fn invalidate(paths: &StudioPaths, account_id: &str) -> Result<()> {
    let mut document = load(paths, account_id)?;
    document.auth_generation = document.auth_generation.saturating_add(1);
    document.configuration = None;
    save(paths, account_id, &document)
}

pub(in crate::studio::runtime) fn remove(paths: &StudioPaths, account_id: &str) -> Result<()> {
    let path = paths.acp_config_cache_file(account_id)?;
    pl_tool::workspace::path_safety::validate_path_for_write(paths.home(), &path)?;
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(in crate::studio::runtime) fn known_probe_ids(
    paths: &StudioPaths,
    account_id: &str,
) -> BTreeSet<String> {
    load(paths, account_id)
        .map(|cache| cache.probe_ids)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_cache_expires_at_thirty_days_and_a_new_observation_restarts_its_lifetime() {
        let first_read = 1_780_000_000;
        let seconds_per_day = 86_400;
        let deadline = first_read + 30 * seconds_per_day;
        let mut entry = ConfigurationObservation {
            observation_id: uuid::Uuid::new_v4(),
            snapshot: AcpConfigSnapshot {
                account_id: "no-model-control".into(),
                connection_revision: 12,
                server_version: None,
                fetched_at: first_read,
                capabilities: None,
                config_options: Some(Vec::new()),
                modes: None,
            },
            probe_generation: Some(13),
            legacy_available_models: Some(Vec::new()),
        };
        assert!(!entry.is_fresh_at(first_read + seconds_per_day, FRESH_SECONDS));
        assert!(
            entry.models_are_fresh_at(deadline - 1),
            "an observed empty list is cacheable"
        );
        assert!(!entry.models_are_fresh_at(deadline));
        assert!(!entry.models_are_fresh_at(deadline + 1));

        let new_read = deadline + 1;
        entry.snapshot.fetched_at = new_read;
        assert!(entry.models_are_fresh_at(new_read));
        assert!(entry.models_are_fresh_at(new_read + 30 * seconds_per_day - 1));
        assert!(!entry.models_are_fresh_at(new_read + 30 * seconds_per_day));
        entry.legacy_available_models = None;
        assert!(
            !entry.models_are_fresh_at(new_read),
            "pre-model cache needs a probe"
        );
    }
}
