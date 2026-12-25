//! Version 2 of the existing recovery journal: each resource owns its schema identity.
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{
    CANDIDATE_DIR_NAME, JOURNAL_FILE_NAME, MigrationPhase, ORIGINAL_DIR_NAME, ResourcePlan,
    ResourceWriter, atomic_write, config_resource_path, digest, operation_dir,
    validate_profile_resource_path, write_protected,
};
use crate::config::document_migration::{chatgpt, load_main, load_profile};
use pl_studio_config::agent_profile::{system_profile_ids, validate_user_agent_profile_id};
use pl_studio_config::credential::CredentialStore;
use pl_studio_config::current_document::MainDocumentExt as _;
use pl_studio_config::current_document::main::main_from_config;
use pl_studio_config::ports::AgentDefinitionCatalog;
use pl_studio_config::store::ConfigPaths;
use pl_studio_config::toml_schema::{LoadedDocument, migration_error};
use pl_studio_config::{
    AccountId, AcpDefinitionsSnapshot, AgentBinding, ModelRouteConfig, ReasoningEffort,
    STUDIO_CONFIG_FILE_NAME, STUDIO_CONFIG_SCHEMA_VERSION, StudioConfig,
};

pub const VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum DocumentFamily {
    Main,
    Profile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Resource {
    document: DocumentFamily,
    relative_path: String,
    source_version: Option<u32>,
    target_version: u32,
    original_hash: String,
    candidate_hash: String,
    replaced: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Journal {
    version: u32,
    operation_id: String,
    phase: MigrationPhase,
    /// A Profile-only operation does not replace the unchanged main document.
    unchanged_main_hash: Option<String>,
    resources: Vec<Resource>,
}

fn text<'a>(path: &Path, bytes: &'a [u8], entity: &'static str, target: u32) -> Result<&'a str> {
    std::str::from_utf8(bytes)
        .map_err(|error| migration_error(path, entity, None, target, "UTF-8", error))
}

pub(super) fn main_document(
    path: &Path,
    bytes: &[u8],
    agents: &dyn AgentDefinitionCatalog,
) -> Result<(StudioConfig, u32, bool)> {
    let loaded = load_main(
        path,
        text(path, bytes, "studio-config", STUDIO_CONFIG_SCHEMA_VERSION)?,
    )?;
    let source = loaded.source_version;
    let config = loaded
        .document
        .into_config(|| system_profile_ids(agents))
        .map_err(|error| {
            migration_error(
                path,
                "studio-config",
                Some(source),
                STUDIO_CONFIG_SCHEMA_VERSION,
                "validate",
                error,
            )
        })?;
    Ok((config, source, loaded.migrated))
}

fn current_main(
    paths: &ConfigPaths,
    agents: &dyn AgentDefinitionCatalog,
) -> Result<(StudioConfig, Option<String>)> {
    let bytes = match fs::read(paths.config_file()) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match fs::symlink_metadata(paths.config_file()) {
                Err(metadata) if metadata.kind() == std::io::ErrorKind::NotFound => {
                    return Ok((StudioConfig::default_config()?, None));
                }
                _ => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    };
    let (config, source, migrated) = main_document(paths.config_file(), &bytes, agents)?;
    ensure!(
        !migrated && source == STUDIO_CONFIG_SCHEMA_VERSION,
        "pending Profile operation requires its current main snapshot"
    );
    Ok((config, Some(digest(&bytes))))
}

fn ensure_main_absent(paths: &ConfigPaths) -> Result<()> {
    match fs::read(paths.config_file()) {
        Ok(_) => Err(anyhow::anyhow!(
            "main config appeared during Profile-only migration"
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match fs::symlink_metadata(paths.config_file()) {
                Err(metadata) if metadata.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(metadata) => Err(metadata.into()),
                Ok(_) => Err(error.into()),
            }
        }
        Err(error) => Err(error.into()),
    }
}

fn verify_profile_main_guard(paths: &ConfigPaths, expected_hash: Option<&str>) -> Result<()> {
    if let Some(expected_hash) = expected_hash {
        let bytes = fs::read(paths.config_file())?;
        ensure!(
            digest(&bytes) == expected_hash,
            "unchanged main snapshot conflicts with journal"
        );
        return Ok(());
    }
    ensure_main_absent(paths)
}

fn unchanged_profile_main(
    paths: &ConfigPaths,
    expected_hash: Option<&str>,
    agents: &dyn AgentDefinitionCatalog,
) -> Result<StudioConfig> {
    let Some(expected_hash) = expected_hash else {
        ensure_main_absent(paths)?;
        return Ok(StudioConfig::default_config()?);
    };
    let bytes = fs::read(paths.config_file())?;
    ensure!(
        digest(&bytes) == expected_hash,
        "unchanged main snapshot conflicts with journal"
    );
    let (config, source, migrated) = main_document(paths.config_file(), &bytes, agents)?;
    if source == STUDIO_CONFIG_SCHEMA_VERSION && !migrated {
        let (current, hash) = current_main(paths, agents)?;
        ensure!(
            hash.as_deref() == Some(expected_hash),
            "unchanged main snapshot conflicts with journal"
        );
        return Ok(current);
    }
    ensure!(
        (34..STUDIO_CONFIG_SCHEMA_VERSION).contains(&source) && migrated,
        "unchanged main snapshot is not an admitted Profile-journal version"
    );
    Ok(config)
}

fn validate_profile(
    path: &Path,
    content: &[u8],
    config: &StudioConfig,
    acp: &AcpDefinitionsSnapshot,
    require_current: bool,
    agents: &dyn AgentDefinitionCatalog,
) -> Result<LoadedDocument<pl_studio_config::current_document::ProfileDocument>> {
    let loaded = load_profile(path, text(path, content, "agent-profile", 3)?)?;
    if require_current {
        ensure!(
            !loaded.migrated,
            "Profile candidate must use the current schema"
        );
    }
    let source = loaded.source_version;
    let profile = loaded.document.clone().into_profile().map_err(|error| {
        migration_error(path, "agent-profile", Some(source), 3, "validate", error)
    })?;
    let profile_id = path
        .file_stem()
        .and_then(|name| name.to_str())
        .context("invalid Profile filename")?;
    validate_user_agent_profile_id(profile_id, agents)?;
    pl_studio_config::current_document::validate_user_profile_fields(profile_id, &profile)
        .map_err(|error| {
            migration_error(path, "agent-profile", Some(source), 3, "validate", error)
        })?;
    if loaded.migrated || require_current {
        let valid_references = match &profile.binding {
            AgentBinding::Native(native) => {
                let route = native
                    .route
                    .as_ref()
                    .context("Native Profile route is required")?;
                config
                    .models
                    .route_availability(&ModelRouteConfig {
                        account_id: AccountId::new(route.account_id.clone())?,
                        model_id: route.model_id.clone(),
                        effort: route.effort.clone().map(ReasoningEffort::new),
                    })
                    .map(|_| ())
            }
            AgentBinding::Acp(_) => pl_studio_config::current_document::validate_user_profile(
                profile_id, &profile, config, acp,
            ),
        };
        valid_references.map_err(|error| {
            migration_error(path, "agent-profile", Some(source), 3, "references", error)
        })?;
    }
    Ok(loaded)
}

fn resource(
    plan: &ResourcePlan,
    document: DocumentFamily,
    source: Option<u32>,
    target: u32,
) -> Resource {
    Resource {
        document,
        relative_path: plan.relative_path.clone(),
        source_version: source,
        target_version: target,
        original_hash: plan.original_hash(),
        candidate_hash: plan.candidate_hash(),
        replaced: false,
    }
}

fn read_resource_disk_bytes(paths: &ConfigPaths, relative_path: &str) -> Result<Vec<u8>> {
    Ok(fs::read(config_resource_path(paths, relative_path))?)
}

pub(super) fn prepare(
    paths: &ConfigPaths,
    credentials: &dyn CredentialStore,
    original: Option<&[u8]>,
    write: ResourceWriter<'_>,
    agents: &dyn AgentDefinitionCatalog,
) -> Result<StudioConfig> {
    let mut plans = Vec::new();
    let mut resources = Vec::new();
    let (config, unchanged_main_hash) = if let Some(original) = original {
        let raw = text(
            paths.config_file(),
            original,
            "studio-config",
            STUDIO_CONFIG_SCHEMA_VERSION,
        )?;
        let loaded = load_main(paths.config_file(), raw)?;
        let source = loaded.source_version;
        let migrated = loaded.migrated;
        let config = loaded
            .document
            .into_config(|| system_profile_ids(agents))
            .map_err(|error| {
                migration_error(
                    paths.config_file(),
                    "studio-config",
                    Some(source),
                    STUDIO_CONFIG_SCHEMA_VERSION,
                    "validate",
                    error,
                )
            })?;
        if migrated {
            let candidate = main_from_config(&config)?.encode()?;
            let plan = ResourcePlan {
                relative_path: STUDIO_CONFIG_FILE_NAME.into(),
                original: original.to_vec(),
                candidate: candidate.into_bytes(),
            };
            resources.push(resource(
                &plan,
                DocumentFamily::Main,
                Some(source),
                STUDIO_CONFIG_SCHEMA_VERSION,
            ));
            plans.push(plan);
            (config, None)
        } else {
            (config, Some(digest(original)))
        }
    } else {
        (StudioConfig::default_config()?, None)
    };
    let acp =
        pl_studio_config::acp_resource::scan(&paths.acp_dir(), paths.reads_user_configuration());
    let mut names = Vec::new();
    match fs::read_dir(paths.agents_dir()) {
        Ok(entries) => {
            for entry in entries {
                let path = entry?.path();
                if path.extension().and_then(|value| value.to_str()) == Some("toml") {
                    names.push(path);
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    names.sort();
    for path in names {
        let original = fs::read(&path)?;
        let loaded = validate_profile(&path, &original, &config, &acp, false, agents)?;
        if !loaded.migrated {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("invalid Profile filename")?;
        let plan = ResourcePlan {
            relative_path: format!("agents/{name}"),
            original,
            candidate: loaded.document.encode()?.into_bytes(),
        };
        resources.push(resource(
            &plan,
            DocumentFamily::Profile,
            (loaded.source_version != 0).then_some(loaded.source_version),
            3,
        ));
        plans.push(plan);
    }
    if plans.is_empty() {
        return Ok(config);
    }
    for (plan, entry) in plans.iter().zip(&resources) {
        ensure!(
            read_resource_disk_bytes(paths, &plan.relative_path)? == plan.original,
            "configuration resource changed during migration preparation"
        );
        let path = config_resource_path(paths, &plan.relative_path);
        match entry.document {
            DocumentFamily::Main => {
                let (_, version, migrated) = main_document(&path, &plan.candidate, agents)?;
                ensure!(
                    version == STUDIO_CONFIG_SCHEMA_VERSION && !migrated,
                    "invalid main candidate"
                );
            }
            DocumentFamily::Profile => {
                validate_profile(&path, &plan.candidate, &config, &acp, true, agents)?;
            }
        }
    }
    let directory = operation_dir(paths);
    ensure!(
        !directory.join(JOURNAL_FILE_NAME).exists(),
        "pending configuration migration must be resumed first"
    );
    for plan in &plans {
        pl_studio_config::store::write_config_backup(
            &config_resource_path(paths, &plan.relative_path),
            &plan.original,
            "migrated",
        )?;
        write_protected(&directory, ORIGINAL_DIR_NAME, plan, &plan.original)?;
        write_protected(&directory, CANDIDATE_DIR_NAME, plan, &plan.candidate)?;
    }
    let mut journal = Journal {
        version: VERSION,
        operation_id: format!("resources-{}", digest(&serde_json::to_vec(&resources)?)),
        phase: MigrationPhase::Prepared,
        unchanged_main_hash,
        resources,
    };
    write_journal(&directory, &journal)?;
    commit(paths, credentials, &mut journal, write, agents)
}

pub(super) fn resume(
    paths: &ConfigPaths,
    credentials: &dyn CredentialStore,
    bytes: &[u8],
    agents: &dyn AgentDefinitionCatalog,
) -> Result<StudioConfig> {
    let mut journal: Journal = serde_json::from_slice(bytes)?;
    commit(paths, credentials, &mut journal, &atomic_write, agents)
}

fn validate_resources(journal: &Journal, agents: &dyn AgentDefinitionCatalog) -> Result<()> {
    ensure!(
        journal.version == VERSION,
        "unsupported resource migration journal"
    );
    ensure!(
        !journal.resources.is_empty(),
        "empty resource migration journal"
    );
    let mut seen = BTreeSet::new();
    for resource in &journal.resources {
        ensure!(
            seen.insert(&resource.relative_path),
            "duplicate migration resource"
        );
        match resource.document {
            DocumentFamily::Main => {
                ensure!(
                    resource.relative_path == STUDIO_CONFIG_FILE_NAME,
                    "invalid main resource path"
                );
                ensure!(
                    resource
                        .source_version
                        .is_some_and(|source| (34..resource.target_version).contains(&source))
                        && (37..=STUDIO_CONFIG_SCHEMA_VERSION).contains(&resource.target_version),
                    "invalid main resource versions"
                );
            }
            DocumentFamily::Profile => {
                validate_profile_resource_path(&resource.relative_path, agents)?;
                ensure!(
                    resource.target_version == 3
                        && resource
                            .source_version
                            .is_none_or(|source| matches!(source, 1 | 2)),
                    "invalid Profile resource versions"
                );
            }
        }
    }
    if journal
        .resources
        .iter()
        .any(|resource| resource.document == DocumentFamily::Main)
    {
        ensure!(
            journal.unchanged_main_hash.is_none(),
            "a replaced main cannot also be an unchanged guard"
        );
    }
    Ok(())
}

fn commit(
    paths: &ConfigPaths,
    credentials: &dyn CredentialStore,
    journal: &mut Journal,
    write: ResourceWriter<'_>,
    agents: &dyn AgentDefinitionCatalog,
) -> Result<StudioConfig> {
    validate_resources(journal, agents)?;
    let directory = operation_dir(paths);
    let mut verified = Vec::with_capacity(journal.resources.len());
    for resource in &journal.resources {
        let original = fs::read(
            directory
                .join(ORIGINAL_DIR_NAME)
                .join(&resource.relative_path),
        )?;
        let candidate = fs::read(
            directory
                .join(CANDIDATE_DIR_NAME)
                .join(&resource.relative_path),
        )?;
        ensure!(
            digest(&original) == resource.original_hash,
            "preserved original digest conflict"
        );
        ensure!(
            digest(&candidate) == resource.candidate_hash,
            "candidate digest conflict"
        );
        let disk = read_resource_disk_bytes(paths, &resource.relative_path)?;
        let hash = digest(&disk);
        ensure!(
            hash == resource.original_hash || hash == resource.candidate_hash,
            "resource changed outside the pending migration"
        );
        verified.push(ResourcePlan {
            relative_path: resource.relative_path.clone(),
            original,
            candidate,
        });
    }
    let main = journal
        .resources
        .iter()
        .position(|resource| resource.document == DocumentFamily::Main);
    let (config, main_guard) = if let Some(index) = main {
        let plan = &verified[index];
        let path = paths.config_file();
        let (_, source, _) = main_document(path, &plan.original, agents)?;
        ensure!(
            Some(source) == journal.resources[index].source_version,
            "main source version conflicts with journal"
        );
        let (config, target, migrated) = main_document(path, &plan.candidate, agents)?;
        ensure!(
            target == journal.resources[index].target_version
                && migrated == (target != STUDIO_CONFIG_SCHEMA_VERSION),
            "invalid main candidate version"
        );
        (config, None)
    } else {
        let hash = journal.unchanged_main_hash.as_deref();
        (
            unchanged_profile_main(paths, hash, agents)?,
            hash.map(str::to_owned),
        )
    };
    let acp =
        pl_studio_config::acp_resource::scan(&paths.acp_dir(), paths.reads_user_configuration());
    for (entry, plan) in journal.resources.iter().zip(&verified) {
        let path = config_resource_path(paths, &entry.relative_path);
        match entry.document {
            DocumentFamily::Main => {}
            DocumentFamily::Profile => {
                let loaded = validate_profile(&path, &plan.original, &config, &acp, false, agents)?;
                ensure!(
                    loaded.source_version == entry.source_version.unwrap_or(0) && loaded.migrated,
                    "Profile original contradicts import journal"
                );
                validate_profile(&path, &plan.candidate, &config, &acp, true, agents)?;
            }
        }
    }
    if journal.phase == MigrationPhase::Prepared {
        journal.phase = MigrationPhase::Credentials;
        write_journal(&directory, journal)?;
    }
    if journal.phase == MigrationPhase::Credentials {
        for (index, plan) in verified.iter().enumerate() {
            let entry = &mut journal.resources[index];
            let path = config_resource_path(paths, &entry.relative_path);
            let hash = digest(&read_resource_disk_bytes(paths, &entry.relative_path)?);
            ensure!(
                hash == entry.original_hash || hash == entry.candidate_hash,
                "resource changed during pending commit"
            );
            if hash != entry.candidate_hash {
                if main.is_none() {
                    verify_profile_main_guard(paths, main_guard.as_deref())?;
                }
                if entry.document == DocumentFamily::Main
                    && entry.target_version >= 38
                    && entry.source_version.is_some_and(|source| source < 38)
                {
                    let registrations = chatgpt::registrations(text(
                        &path,
                        &plan.original,
                        "studio-config",
                        STUDIO_CONFIG_SCHEMA_VERSION,
                    )?)?;
                    pl_studio_config::credential_commit::commit_credential_schema_upgrade(
                        paths,
                        credentials,
                        &plan.original,
                        &plan.candidate,
                        registrations.keys().map(String::as_str),
                        |id, old| {
                            chatgpt::migrate_protected(&registrations[id], old).map_err(|error| {
                                pl_protocol::PureError::ConfigError(error.to_string())
                            })
                        },
                        write,
                    )?;
                } else {
                    // Finish historical journals at their original target and digest. A
                    // subsequent maintenance operation then upgrades protected material.
                    write(&path, &plan.candidate)?;
                }
                if main.is_none() {
                    verify_profile_main_guard(paths, main_guard.as_deref())?;
                }
            }
            entry.replaced = true;
            write_journal(&directory, journal)?;
        }
        journal.phase = MigrationPhase::Committing;
        write_journal(&directory, journal)?;
    }
    for entry in &journal.resources {
        ensure!(
            digest(&read_resource_disk_bytes(paths, &entry.relative_path)?) == entry.candidate_hash,
            "resource did not reach its verified candidate"
        );
    }
    if main.is_none() {
        verify_profile_main_guard(paths, main_guard.as_deref())?;
    }
    if let Err(error) = fs::remove_dir_all(&directory) {
        tracing::warn!(%error, "configuration migration journal cleanup failed");
    }
    Ok(config)
}

fn write_journal(directory: &Path, journal: &Journal) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(journal)?;
    atomic_write(&directory.join(JOURNAL_FILE_NAME), &bytes)?;
    Ok(())
}
