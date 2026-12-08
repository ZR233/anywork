//! Project Skills catalog 的核心类型：运行时 owner、状态快照与本地 registry 构造。

use crate::studio::runtime::latest_observation::LatestObservation;
use crate::studio::runtime::latest_observation::validate_scope;
use pl_lifecycle::CancellationToken;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::ObservedResource;
use crate::studio::ids::unix_seconds;
use anyhow::{Context, Result};
use pl_tool::skill::{
    FileSystemSkillProvider, FrozenSkillCatalog, SkillProviderRegistration, SkillRegistry,
    SkillSummary,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock, watch};

use super::system;

pl_bus::channel_family!(pub(super) SKILLS: String => (), Signal);

/// Project skills catalog 的唯一内存 owner。
#[derive(Clone)]
pub struct SkillCatalogRuntime {
    /// Uninitialized exists from Owner construction, not workspace creation or first read.
    pub(super) initialized_at: i64,
    pub(super) command_lock: Arc<Mutex<()>>,
    pub(super) states: Arc<RwLock<BTreeMap<String, WorkspaceSkills>>>,
    pub(super) updates: pl_bus::Bus,
    pub(super) system_skills_dir: Option<Arc<PathBuf>>,
    pub(super) registry: SkillRegistry,
    pub(super) search_options: pl_tool::skill::SkillSearchOptions,
    pub(super) local_executor:
        std::result::Result<pl_remote_helper::Executor, pl_remote_helper::ExecutionError>,
    _provider_registrations: Vec<Arc<SkillProviderRegistration>>,
}

pub(super) struct WorkspaceSkills {
    pub(super) snapshot: SkillsStateSnapshot,
    pub(super) tool_updates: Option<watch::Sender<u64>>,
}

/// 某 Project 已发布且可被未来 Turn 冻结的 catalog。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsStateSnapshot {
    pub workspace_id: String,
    pub state: ObservedResource<SkillsStateData>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsStateData {
    pub config_fingerprint: String,
    pub catalog_revision: u64,
    pub catalog: Arc<FrozenSkillCatalog>,
}

/// Cached Studio Skill search result over one published catalog revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillSearchResult {
    pub workspace_id: String,
    pub catalog_revision: u64,
    pub matches: Vec<SkillSummary>,
    pub truncated: bool,
}

impl SkillCatalogRuntime {
    /// Unknown workspaces deliver Uninitialized without inserting a catalog entry.
    pub(crate) fn observe_skills(
        &self,
        workspace_id: String,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::StudioSkillsStateSnapshot>> {
        validate_scope(&workspace_id, "workspace_id")?;
        let signal = self.subscribe_state(workspace_id.clone());
        let owner = self.clone();
        Ok(LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                let (owner, workspace_id) = (owner.clone(), workspace_id.clone());
                async move {
                    Ok(Some(crate::StudioSkillsStateSnapshot::from(
                        owner.read(&workspace_id).await,
                    )))
                }
            },
            |value| value.state.revision(),
        ))
    }

    pub(in crate::studio::runtime) fn subscribe_state(
        &self,
        workspace_id: String,
    ) -> pl_bus::Subscription<(), pl_bus::Signal> {
        self.updates
            .subscribe(SKILLS.at(workspace_id))
            .expect("the Skills owner does not explicitly close its bus")
    }
}

impl SkillsStateSnapshot {
    pub(in crate::studio) fn catalog_for_turn(&self) -> Option<Arc<FrozenSkillCatalog>> {
        self.state.value().map(|data| data.catalog.clone())
    }
}

impl SkillCatalogRuntime {
    pub(in crate::studio::runtime) async fn subscribe_tool_catalog(
        &self,
        workspace_id: &str,
    ) -> watch::Receiver<u64> {
        self.states
            .write()
            .await
            .entry(workspace_id.to_owned())
            .or_insert_with(|| WorkspaceSkills {
                snapshot: empty_snapshot(workspace_id, self.initialized_at),
                tool_updates: None,
            })
            .tool_updates
            .get_or_insert_with(|| watch::Sender::new(0))
            .subscribe()
    }

    /// Creates the Studio catalog owner with its product-owned system Skills directory.
    pub(in crate::studio) fn new(
        system_skills_dir: PathBuf,
        executor: pl_remote_helper::Executor,
        search_options: pl_tool::skill::SkillSearchOptions,
    ) -> Self {
        let initialized_at = unix_seconds();
        tracing::debug!(include_default_user_dir = search_options.include_default_user_dir, additional_dirs = ?search_options.additional_dirs, "Skill search policy");
        let (registry, provider_registrations) = local_registry(search_options.clone());
        Self {
            initialized_at,
            command_lock: Arc::new(Mutex::new(())),
            states: Arc::new(RwLock::new(BTreeMap::new())),
            updates: pl_bus::Bus::new(),
            local_executor: Ok(executor),
            system_skills_dir: Some(Arc::new(system_skills_dir)),
            registry,
            search_options,
            _provider_registrations: provider_registrations,
        }
    }

    pub(in crate::studio::runtime) async fn refresh_system_skills(&self) -> Result<()> {
        let system_skills_dir = self
            .system_skills_dir
            .as_ref()
            .context("system Skills directory is not configured")?
            .as_ref()
            .clone();
        tokio::task::spawn_blocking(move || system::refresh_system_skills(&system_skills_dir))
            .await
            .map_err(|error| anyhow::anyhow!("system Skills refresh task failed: {error}"))?
    }
}

impl Default for SkillCatalogRuntime {
    fn default() -> Self {
        let initialized_at = unix_seconds();
        let (registry, provider_registrations) = local_registry(Default::default());
        Self {
            initialized_at,
            command_lock: Arc::new(Mutex::new(())),
            states: Arc::new(RwLock::new(BTreeMap::new())),
            updates: pl_bus::Bus::new(),
            local_executor: pl_remote_helper::Executor::local(),
            system_skills_dir: None,
            registry,
            search_options: Default::default(),
            _provider_registrations: provider_registrations,
        }
    }
}

pub(super) fn empty_snapshot(workspace_id: &str, initialized_at: i64) -> SkillsStateSnapshot {
    SkillsStateSnapshot {
        workspace_id: workspace_id.to_string(),
        state: ObservedResource::uninitialized(initialized_at),
    }
}

fn local_registry(
    search_options: pl_tool::skill::SkillSearchOptions,
) -> (SkillRegistry, Vec<Arc<SkillProviderRegistration>>) {
    let registry = SkillRegistry::new();
    let mut registrations = Vec::new();
    if let Ok(registration) = registry
        .register(Arc::new(
            FileSystemSkillProvider::configured_readonly_with_options(search_options),
        ))
        .map(Arc::new)
        .map_err(|error| tracing::error!(%error, "failed to register filesystem Skill provider"))
    {
        registrations.push(registration);
    }
    (registry, registrations)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn uninitialized_reads_and_tool_registration_keep_the_owner_baseline() {
        // Independent Owners may have equal timestamps; each must keep its own baseline.
        for mut owner in [
            SkillCatalogRuntime::default(),
            SkillCatalogRuntime::default(),
        ] {
            // Model an earlier construction without sleeping or depending on an exact wall time.
            owner.initialized_at = owner.initialized_at.saturating_sub(60);
            let cloned = owner.clone();
            let expected = SkillsStateSnapshot {
                workspace_id: "unknown".to_owned(),
                state: ObservedResource::uninitialized(owner.initialized_at),
            };

            let reader = owner
                .observe_skills(
                    "unknown".into(),
                    "owner",
                    Default::default(),
                    Default::default(),
                )
                .unwrap();
            let frame = reader.next().await.unwrap().expect("unknown baseline");
            assert_eq!(frame.stamp.revision, expected.state.revision());
            assert_eq!(frame.value, expected.clone().into());
            reader.close().await.unwrap();
            assert_eq!(owner.read("unknown").await, expected);
            assert!(owner.search("unknown", "skill", 1).await.is_err());
            assert_eq!(cloned.read("unknown").await, expected);
            assert_eq!(owner.read("other").await.state, expected.state);
            assert!(owner.states.read().await.is_empty());

            let first = owner.subscribe_tool_catalog("unknown").await;
            assert_eq!(*first.borrow(), 0);
            assert_eq!(cloned.read("unknown").await, expected);
            let second = cloned.subscribe_tool_catalog("unknown").await;
            assert_eq!(*second.borrow(), 0);
            assert_eq!(owner.read("unknown").await, expected);
            assert_eq!(owner.read("other").await.state, expected.state);
            assert_eq!(owner.states.read().await.len(), 1);
        }
    }

    #[tokio::test]
    async fn failed_required_source_never_prepares_a_turn_from_last_good_or_empty_catalog()
    -> Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let extra = root.path().join("extra");
        std::fs::create_dir_all(&workspace)?;
        std::fs::create_dir_all(extra.join("required-skill"))?;
        std::fs::write(
            extra.join("required-skill/SKILL.md"),
            "---\nname: required-skill\ndescription: original catalog\n---\nbody\n",
        )?;
        let options =
            pl_tool::skill::SkillSearchOptions::resolve(false, [extra.clone()], root.path())?;
        let (registry, registrations) = local_registry(options.clone());
        let owner = SkillCatalogRuntime {
            registry,
            _provider_registrations: registrations,
            search_options: options,
            ..Default::default()
        };
        let config = pl_tool::skill::SkillsConfig {
            system: pl_tool::skill::SystemSkillsConfig { enabled: false },
            ..Default::default()
        };
        let prepared = owner
            .prepare_thread_catalog(
                "project",
                &workspace,
                &config,
                tokio_util::sync::CancellationToken::new(),
                None,
            )
            .await?
            .context("complete preparation")?;
        assert!(prepared.0.find("required-skill").is_some());
        std::fs::remove_dir_all(&extra)?;
        assert!(
            owner
                .prepare_thread_catalog(
                    "project",
                    &workspace,
                    &config,
                    tokio_util::sync::CancellationToken::new(),
                    None
                )
                .await
                .is_err()
        );
        let snapshot = owner.read("project").await;
        assert_eq!(snapshot.state.kind(), crate::ObservedResourceKind::Degraded);
        assert!(
            snapshot.state.value().is_some(),
            "Settings may still display last-good data"
        );
        assert!(
            owner
                .prepare_thread_catalog(
                    "new-project",
                    &workspace,
                    &config,
                    tokio_util::sync::CancellationToken::new(),
                    None
                )
                .await
                .is_err()
        );
        assert_eq!(
            owner.read("new-project").await.state.kind(),
            crate::ObservedResourceKind::Failed
        );
        Ok(())
    }
}
