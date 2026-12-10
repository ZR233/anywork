//! Current integer TOML envelope shared with explicit maintenance.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use version_migrate::Versioned;

#[derive(Debug, thiserror::Error)]
#[error(
    "{document} TOML schema operation failed at {stage} in {path} (source {source_version:?}, target {target_version})"
)]
pub struct DocumentMigrationFailed {
    path: PathBuf,
    document: &'static str,
    source_version: Option<u32>,
    target_version: u32,
    stage: &'static str,
    #[source]
    source: anyhow::Error,
}

#[derive(Debug, thiserror::Error)]
#[error("{document} TOML migration path is invalid")]
pub struct DocumentChainInvalid {
    document: &'static str,
    #[source]
    source: anyhow::Error,
}

/// Keep the underlying cause, without adding file contents or credentials to context.
pub fn migration_error(
    path: &Path,
    document: &'static str,
    source_version: Option<u32>,
    target_version: u32,
    stage: &'static str,
    error: impl Into<anyhow::Error>,
) -> anyhow::Error {
    anyhow::Error::new(DocumentMigrationFailed {
        path: path.to_owned(),
        document,
        source_version,
        target_version,
        stage,
        source: error.into(),
    })
}

pub fn chain_error(document: &'static str, error: impl Into<anyhow::Error>) -> anyhow::Error {
    anyhow::Error::new(DocumentChainInvalid {
        document,
        source: error.into(),
    })
}

/// A version is a document's integer schema, not an application semver.
pub fn integer_version(version: &str) -> Result<u32> {
    let version = semver::Version::parse(version)?;
    ensure!(
        version.minor == 0
            && version.patch == 0
            && version.pre.is_empty()
            && version.build.is_empty(),
        "document schema must use an integer major version"
    );
    u32::try_from(version.major).context("document schema exceeds u32")
}

/// A resource with a fallible preflight can retain typed causes before the library's
/// Serde boundary. Parsing remains shared so diagnostics never include source lines.
pub fn parse(path: &Path, content: &str, entity: &'static str, target: u32) -> Result<toml::Table> {
    toml::from_str(content).map_err(|mut error: toml::de::Error| {
        error.set_input(None);
        migration_error(path, entity, None, target, "parse", error)
    })
}

/// Current DTO -> TOML directly. The library's JSON save API is deliberately not used.
pub fn encode<D: Versioned + Serialize>(document: &D, version_key: &'static str) -> Result<String> {
    encode_value(toml::Value::try_from(document)?, D::VERSION, version_key)
}

pub fn encode_value(
    mut value: toml::Value,
    version: &'static str,
    version_key: &'static str,
) -> Result<String> {
    let version = integer_version(version)?;
    ensure!(version > 0, "cannot persist an unversioned import DTO");
    let table = value
        .as_table_mut()
        .context("document must be a TOML table")?;
    ensure!(
        !table.contains_key(version_key),
        "document DTO must not contain its root schema header"
    );
    table.insert(version_key.into(), i64::from(version).into());
    toml::to_string_pretty(&value).map_err(Into::into)
}

/// Current documents are admitted by their integer header and decoded as the current DTO.
/// This path does not construct or run a migrator.
pub fn decode_current<D>(
    path: &Path,
    content: &str,
    entity: &'static str,
    version_key: &'static str,
) -> Result<D>
where
    D: Versioned + DeserializeOwned,
{
    let target = integer_version(D::VERSION).map_err(|error| chain_error(entity, error))?;
    let table = parse(path, content, entity, target)?;
    decode_current_table(path, table, entity, version_key)
}

/// Same current-header admission for a table the caller already parsed once.
pub fn decode_current_table<D>(
    path: &Path,
    mut table: toml::Table,
    entity: &'static str,
    version_key: &'static str,
) -> Result<D>
where
    D: Versioned + DeserializeOwned,
{
    let target = integer_version(D::VERSION).map_err(|error| chain_error(entity, error))?;
    let found = integer_header(&table, version_key);
    if found != Some(target) {
        return Err(migration_error(
            path,
            entity,
            found,
            target,
            "decode",
            anyhow::anyhow!("unsupported document schema"),
        ));
    }
    table.remove(version_key);
    toml::Value::Table(table)
        .try_into()
        .map_err(|error| migration_error(path, entity, Some(target), target, "decode", error))
}

pub fn integer_header(table: &toml::Table, version_key: &str) -> Option<u32> {
    match table.get(version_key) {
        Some(toml::Value::Integer(version)) if *version >= 0 => u32::try_from(*version).ok(),
        _ => None,
    }
}

pub struct LoadedDocument<D> {
    pub document: D,
    pub source_version: u32,
    pub migrated: bool,
}
