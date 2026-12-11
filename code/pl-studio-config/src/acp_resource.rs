//! ACP definition files and their published, instance-qualified revisions.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tokio::sync::watch;

use super::acp::{AcpServiceDefinition, validate_acp_account_id};
use super::fs_util::document_revision;
use super::fs_util::{
    DirectoryError, DocumentReadError, RevisionedState, WatchedResource, ensure_regular_dir,
    read_document_revision, read_regular_file, write_document_revision,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpDefinitionEntry {
    pub definition: AcpServiceDefinition,
    pub document_revision: u64,
    pub connection_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpDefinitionDiagnostic {
    pub path: PathBuf,
    pub id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpDefinitionsSnapshot {
    pub revision: u64,
    pub definitions: BTreeMap<String, AcpDefinitionEntry>,
    pub diagnostics: Vec<AcpDefinitionDiagnostic>,
}

#[derive(Debug, thiserror::Error)]
pub enum AcpDefinitionError {
    #[error("ACP definition is unavailable")]
    Unavailable,
    #[error("ACP connection revision is stale")]
    StaleConnection,
    #[error("ACP document revision is stale")]
    StaleDocument,
    #[error("invalid ACP definition: {0}")]
    Invalid(String),
    #[error("ACP file operation failed ({0})")]
    Io(#[source] std::io::Error),
}

impl From<std::io::Error> for AcpDefinitionError {
    fn from(error: std::io::Error) -> Self {
        // Preserve the typed OS cause and code, never a caller-supplied error payload.
        Self::Io(error.raw_os_error().map_or_else(
            || std::io::Error::from(error.kind()),
            std::io::Error::from_raw_os_error,
        ))
    }
}

impl AcpDefinitionsSnapshot {
    /// Clone at admission to freeze the definition for the full lifetime of a business instance.
    /// Later reload, disable or delete does not mutate this value or terminate its consumer.
    pub fn resolve(
        &self,
        id: &str,
        expected_connection_revision: u64,
    ) -> Result<AcpServiceDefinition, AcpDefinitionError> {
        let entry = self
            .definitions
            .get(id)
            .ok_or(AcpDefinitionError::Unavailable)?;
        if !entry.definition.enabled {
            return Err(AcpDefinitionError::Unavailable);
        }
        if entry.connection_revision != expected_connection_revision {
            return Err(AcpDefinitionError::StaleConnection);
        }
        Ok(entry.definition.clone())
    }
}

#[derive(Clone)]
struct State {
    snapshot: AcpDefinitionsSnapshot,
    // Kept after deletion: re-adding an id cannot revive a previously admitted revision.
    next_connection_revision: u64,
}

impl RevisionedState for State {
    fn revision(&self) -> u64 {
        self.snapshot.revision
    }

    fn revision_mut(&mut self) -> &mut u64 {
        &mut self.snapshot.revision
    }
}

#[derive(Clone)]
pub struct AcpDefinitionsResource {
    directory: PathBuf,
    read_user_files: bool,
    resource: WatchedResource<State>,
}

impl AcpDefinitionsResource {
    pub fn new(directory: PathBuf, read_user_files: bool) -> Self {
        let resource = Self {
            directory,
            read_user_files,
            resource: WatchedResource::new(State {
                snapshot: AcpDefinitionsSnapshot::default(),
                next_connection_revision: 0,
            }),
        };
        resource.reload();
        resource
    }

    pub fn read(&self) -> AcpDefinitionsSnapshot {
        self.resource.read().snapshot
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.resource.subscribe()
    }

    pub fn resolve(
        &self,
        id: &str,
        expected_connection_revision: u64,
    ) -> Result<AcpServiceDefinition, AcpDefinitionError> {
        self.read().resolve(id, expected_connection_revision)
    }

    pub fn reload(&self) -> AcpDefinitionsSnapshot {
        self.adopt_snapshot(scan(&self.directory, self.read_user_files))
    }

    fn adopt_snapshot(&self, mut scanned: AcpDefinitionsSnapshot) -> AcpDefinitionsSnapshot {
        self.resource
            .publish(|state| {
                for (id, entry) in &mut scanned.definitions {
                    if let Some(previous) = state.snapshot.definitions.get(id)
                        && previous.definition.same_connection(&entry.definition)
                    {
                        entry.connection_revision = previous.connection_revision;
                    } else {
                        state.next_connection_revision = state
                            .next_connection_revision
                            .checked_add(1)
                            .expect("ACP connection revision exhausted");
                        entry.connection_revision = state.next_connection_revision;
                    }
                }
                // The first publication always advances so revision 0 never
                // describes a real directory.
                scanned.revision = state.snapshot.revision;
                let changed = scanned != state.snapshot || scanned.revision == 0;
                if changed {
                    state.snapshot = scanned;
                }
                changed
            })
            .0
            .snapshot
    }

    pub fn save(
        &self,
        definition: &AcpServiceDefinition,
        expected: Option<u64>,
    ) -> Result<AcpDefinitionsSnapshot, AcpDefinitionError> {
        definition
            .validate()
            .map_err(|error| AcpDefinitionError::Invalid(error.to_string()))?;
        let name = format!("{}.toml", definition.id);
        let path = self.directory.join(&name);
        ensure_regular_directory(&self.directory)?;
        check_revision(&path, &definition.id, expected)?;
        let content = definition
            .encode()
            .map_err(|error| AcpDefinitionError::Invalid(error.to_string()))?;
        let revision = write_document_revision(&path, &format!("acp/{name}"), content.as_bytes())?;
        // A single-document command adopts only its own durable bytes. Unrelated external
        // edits, additions and diagnostics remain unpublished until explicit reload.
        let mut next = self.read();
        next.diagnostics
            .retain(|diagnostic| diagnostic.path != path);
        if next
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.id.as_deref() == Some(definition.id.as_str()))
        {
            // A previously published foreign file still claims this id. Saving the target
            // must not silently give it precedence over that cached conflict.
            next.definitions.remove(&definition.id);
            next.diagnostics.push(AcpDefinitionDiagnostic {
                path,
                id: Some(definition.id.clone()),
                message: "conflicting ACP definition id; no file takes precedence".into(),
            });
        } else {
            next.definitions.insert(
                definition.id.clone(),
                AcpDefinitionEntry {
                    definition: definition.clone(),
                    document_revision: revision,
                    connection_revision: 0,
                },
            );
        }
        Ok(self.adopt_snapshot(next))
    }

    pub fn delete(
        &self,
        id: &str,
        expected: u64,
    ) -> Result<AcpDefinitionsSnapshot, AcpDefinitionError> {
        validate_acp_account_id(id)
            .map_err(|error| AcpDefinitionError::Invalid(error.to_string()))?;
        ensure_regular_directory(&self.directory)?;
        let path = self.directory.join(format!("{id}.toml"));
        check_revision(&path, id, Some(expected))?;
        fs::remove_file(&path)?;
        let mut next = self.read();
        next.definitions.remove(id);
        next.diagnostics
            .retain(|diagnostic| diagnostic.path != path);
        Ok(self.adopt_snapshot(next))
    }
}

/// Commands never write through a symlinked or non-directory `acp/`.
fn ensure_regular_directory(path: &Path) -> Result<(), AcpDefinitionError> {
    ensure_regular_dir(path)
        .map(|_| ())
        .map_err(|error| match error {
            DirectoryError::Io(error) => AcpDefinitionError::from(error),
            DirectoryError::Symlink | DirectoryError::NotDirectory => {
                AcpDefinitionError::Invalid("ACP directory must be a regular directory".into())
            }
        })
}

/// A refused document shape is one command-level contract; IO causes keep
/// their typed OS source.
fn read_error(error: DocumentReadError) -> AcpDefinitionError {
    match error {
        DocumentReadError::NotFound(error) | DocumentReadError::Io(error) => error.into(),
        DocumentReadError::Symlink
        | DocumentReadError::NotRegularFile
        | DocumentReadError::TooLarge { .. } => {
            AcpDefinitionError::Invalid("ACP document must be a regular file".into())
        }
    }
}

fn check_revision(path: &Path, id: &str, expected: Option<u64>) -> Result<(), AcpDefinitionError> {
    let actual = match read_document_revision(path, &format!("acp/{id}.toml"), u64::MAX) {
        Ok((_, revision)) => Some(revision),
        Err(DocumentReadError::NotFound(_)) => None,
        Err(error) => return Err(read_error(error)),
    };
    if actual != expected {
        return Err(AcpDefinitionError::StaleDocument);
    }
    Ok(())
}

/// Startup/reload scanner. No recursion, workspace search or implicit command preparation.
pub fn scan(directory: &Path, read_user_files: bool) -> AcpDefinitionsSnapshot {
    let mut snapshot = AcpDefinitionsSnapshot::default();
    if !read_user_files {
        return snapshot;
    }
    let mut diagnose = |path, id, message| {
        snapshot
            .diagnostics
            .push(AcpDefinitionDiagnostic { path, id, message });
    };
    if let Err(error) = ensure_regular_directory(directory) {
        diagnose(directory.to_path_buf(), None, error.to_string());
        return snapshot;
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return snapshot,
        Err(error) => {
            diagnose(
                directory.to_path_buf(),
                None,
                AcpDefinitionError::from(error).to_string(),
            );
            return snapshot;
        }
    };
    let mut paths = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => paths.push(entry.path()),
            Err(error) => diagnose(
                directory.to_path_buf(),
                None,
                AcpDefinitionError::from(error).to_string(),
            ),
        }
    }
    paths.sort();
    let mut claims: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for path in paths {
        if path.extension().and_then(|s| s.to_str()) != Some("toml") {
            continue;
        }
        let id = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned);
        let parsed = (|| -> Result<_, AcpDefinitionError> {
            let id = id
                .as_deref()
                .ok_or_else(|| AcpDefinitionError::Invalid("non-UTF-8 ACP filename".into()))?;
            validate_acp_account_id(id).map_err(|e| AcpDefinitionError::Invalid(e.to_string()))?;
            let bytes = read_regular_file(&path).map_err(read_error)?;
            let content = std::str::from_utf8(&bytes)
                .map_err(|_| AcpDefinitionError::Invalid("ACP document is not UTF-8".into()))?;
            if let Ok(raw) = toml::from_str::<toml::Value>(content)
                && let Some(claim) = raw.get("id").and_then(toml::Value::as_str)
                && validate_acp_account_id(claim).is_ok()
            {
                claims.entry(claim.into()).or_default().push(path.clone());
            }
            let definition = AcpServiceDefinition::decode(content, id)
                .map_err(|e| AcpDefinitionError::Invalid(e.to_string()))?;
            Ok((
                id.to_owned(),
                AcpDefinitionEntry {
                    definition,
                    document_revision: document_revision(&format!("acp/{id}.toml"), &bytes),
                    connection_revision: 0,
                },
            ))
        })();
        match parsed {
            Ok((id, entry)) => {
                snapshot.definitions.insert(id, entry);
            }
            Err(error) => snapshot.diagnostics.push(AcpDefinitionDiagnostic {
                path,
                id: id.filter(|value| validate_acp_account_id(value).is_ok()),
                message: error.to_string(),
            }),
        }
    }
    for (id, paths) in claims {
        if paths.len() < 2 {
            continue;
        }
        snapshot.definitions.remove(&id);
        for path in paths {
            snapshot.diagnostics.push(AcpDefinitionDiagnostic {
                path,
                id: Some(id.clone()),
                message: "conflicting ACP definition id; no file takes precedence".into(),
            });
        }
    }
    snapshot
}
