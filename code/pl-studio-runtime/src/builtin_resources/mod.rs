//! Product-owned builtin resources published from the embedded bundle.
//!
//! One bundle carries both trees (`assets/instructions` and `assets/skills`). `Refresh` mirrors
//! the complete bundle into `<home>/studio/builtin` through a validated staging directory and an
//! atomic swap; `Preserve` never writes and only reads what is already published. Both policies
//! end on the same disk read (`InstructionCatalog::load_from_dir`), so the catalog revision always
//! describes the files that are actually on disk.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use pl_tool::workspace::path_safety::{
    PathSafetyError, is_link_or_reparse, remove_dir_all_no_follow,
};
use rust_embed::Embed;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::studio::paths::StudioPaths;

#[cfg(test)]
mod tests;

/// Build-time identity of the embedded bundle; both trees are covered by one digest.
const BUNDLE_FINGERPRINT: &str =
    include_str!(concat!(env!("OUT_DIR"), "/builtin_resources_fingerprint"));

const MANIFEST_FILE_NAME: &str = ".builtin-manifest.json";
const MANIFEST_VERSION: u32 = 1;
const STAGING_PREFIX: &str = ".builtin-staging-";
const BACKUP_PREFIX: &str = ".builtin-backup-";
const INSTRUCTIONS_TREE: &str = "instructions";
const SKILLS_TREE: &str = "skills";

#[derive(Embed)]
#[folder = "assets/instructions/"]
#[compression = "zstd"]
struct BundledInstructions;

#[derive(Embed)]
#[folder = "assets/skills/"]
#[compression = "zstd"]
struct BundledSkills;

/// How one startup treats the product-owned builtin resource directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuiltinResourcePolicy {
    /// Mirror the embedded bundle into the product-owned directory.
    #[default]
    Refresh,
    /// Keep the published directory exactly as it is and only read it.
    Preserve,
}

impl BuiltinResourcePolicy {
    fn label(self) -> &'static str {
        match self {
            Self::Refresh => "refresh",
            Self::Preserve => "preserve",
        }
    }
}

/// Every failure names the exact path and, where a user can act, the recovery step.
#[derive(Debug, thiserror::Error)]
pub enum BuiltinResourceError {
    #[error("failed to inspect builtin resource path '{}': {source}", .path.display())]
    Inspect {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to {operation} '{}': {source}", .path.display())]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to {operation} '{}': {source}", .path.display())]
    PathSafety {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: PathSafetyError,
    },
    #[error(
        "builtin resource path '{}' is a symbolic link or reparse point; remove it manually and start again",
        .path.display()
    )]
    UnsafePath { path: PathBuf },
    #[error("builtin resource path '{}' is not a directory", .path.display())]
    NotADirectory { path: PathBuf },
    #[error(
        "builtin resource path '{}' is neither a regular file nor a directory",
        .path.display()
    )]
    UnsupportedEntry { path: PathBuf },
    #[error("invalid embedded builtin resource '{path}': {reason}")]
    InvalidBundle { path: String, reason: String },
    #[error(
        "the bundled builtin instruction catalog staged at '{}' is invalid: {source}",
        .path.display()
    )]
    BundledCatalog {
        path: PathBuf,
        #[source]
        source: crate::PureError,
    },
    #[error(
        "the published builtin instruction catalog at '{}' is invalid: {source}",
        .path.display()
    )]
    PublishedCatalog {
        path: PathBuf,
        #[source]
        source: crate::PureError,
    },
    #[error(
        "--keep-builtin-resources requires an existing builtin resource directory at '{}'; start once without --keep-builtin-resources to publish the bundled resources",
        .path.display()
    )]
    PreserveMissing { path: PathBuf },
    #[error(
        "--keep-builtin-resources rejected '{}': {reason}; repair it or start without --keep-builtin-resources to restore the bundled resources",
        .path.display()
    )]
    PreserveRejected { path: PathBuf, reason: String },
    #[error(
        "--keep-builtin-resources rejected the builtin instruction catalog at '{}': {source}; repair the referenced files or start without --keep-builtin-resources to restore the bundled resources",
        .path.display()
    )]
    PreserveCatalog {
        path: PathBuf,
        #[source]
        source: crate::PureError,
    },
}

/// The published builtin resources of one runtime instance.
#[derive(Debug, Clone)]
pub struct BuiltinResources {
    policy: BuiltinResourcePolicy,
    root_dir: PathBuf,
    instructions_dir: PathBuf,
    skills_dir: PathBuf,
    instructions: Arc<crate::InstructionCatalog>,
}

impl BuiltinResources {
    /// Publishes (`Refresh`) or only reads (`Preserve`) the product-owned builtin resources.
    ///
    /// The caller must already hold the Studio instance lock: `Refresh` replaces the published
    /// directory and removes leftovers of an interrupted publish.
    pub fn prepare(
        paths: &StudioPaths,
        policy: BuiltinResourcePolicy,
    ) -> std::result::Result<Self, BuiltinResourceError> {
        let root_dir = paths.builtin_resources_dir();
        let instructions_dir = paths.builtin_instructions_dir();
        let skills_dir = paths.system_skills_dir();
        let instructions = match policy {
            BuiltinResourcePolicy::Refresh => {
                refresh(paths, &root_dir, &instructions_dir)?;
                load_published_catalog(&instructions_dir)?
            }
            BuiltinResourcePolicy::Preserve => preserve(&root_dir, &instructions_dir, &skills_dir)?,
        };
        tracing::info!(
            policy = policy.label(),
            root = %root_dir.display(),
            catalog_revision = %instructions.revision(),
            "builtin resources prepared"
        );
        Ok(Self {
            policy,
            root_dir,
            instructions_dir,
            skills_dir,
            instructions,
        })
    }

    pub fn policy(&self) -> BuiltinResourcePolicy {
        self.policy
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn instructions_dir(&self) -> &Path {
        &self.instructions_dir
    }

    pub fn skills_dir(&self) -> &Path {
        &self.skills_dir
    }

    pub fn instructions(&self) -> &Arc<crate::InstructionCatalog> {
        &self.instructions
    }

    /// Revision of the catalog that was actually read from disk.
    pub fn catalog_revision(&self) -> &str {
        self.instructions.revision()
    }

    /// Build-time identity of the embedded bundle both trees were published from.
    pub fn bundle_fingerprint() -> &'static str {
        BUNDLE_FINGERPRINT.trim()
    }
}

/// Complete inventory of one directory tree, keyed by `/`-separated relative paths.
#[derive(Debug, Default, PartialEq, Eq)]
struct DiskTree {
    /// Relative file path → lowercase SHA-256 hex of the exact bytes (empty when unhashed).
    files: BTreeMap<String, String>,
    directories: BTreeSet<String>,
}

/// The embedded bundle plus the directory set it implies.
struct Bundle {
    files: BTreeMap<String, Vec<u8>>,
    directories: BTreeSet<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct PublishManifest {
    version: u32,
    bundle: String,
    files: BTreeMap<String, String>,
}

impl Bundle {
    fn load() -> std::result::Result<Self, BuiltinResourceError> {
        let mut files = BTreeMap::new();
        collect_embedded::<BundledInstructions>(INSTRUCTIONS_TREE, &mut files)?;
        collect_embedded::<BundledSkills>(SKILLS_TREE, &mut files)?;
        let mut directories = BTreeSet::new();
        for path in files.keys() {
            let mut prefix = String::new();
            let mut components = path.split('/').collect::<Vec<_>>();
            components.pop();
            for component in components {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(component);
                directories.insert(prefix.clone());
            }
        }
        Ok(Self { files, directories })
    }

    fn manifest_bytes(&self) -> Vec<u8> {
        let manifest = PublishManifest {
            version: MANIFEST_VERSION,
            bundle: BuiltinResources::bundle_fingerprint().to_owned(),
            files: self
                .files
                .iter()
                .map(|(path, contents)| (path.clone(), hex::encode(Sha256::digest(contents))))
                .collect(),
        };
        serde_json::to_vec(&manifest).expect("serialize the builtin publish manifest")
    }

    /// Every byte a published tree must contain, including the publish manifest.
    fn staged_files(&self) -> BTreeMap<String, Vec<u8>> {
        let mut files = self.files.clone();
        files.insert(MANIFEST_FILE_NAME.to_owned(), self.manifest_bytes());
        files
    }

    fn expected_tree(&self) -> DiskTree {
        DiskTree {
            files: self
                .staged_files()
                .iter()
                .map(|(path, contents)| (path.clone(), hex::encode(Sha256::digest(contents))))
                .collect(),
            directories: self.directories.clone(),
        }
    }

    fn write_into(&self, staging: &Path) -> std::result::Result<(), BuiltinResourceError> {
        for (relative, contents) in self.staged_files() {
            let path = staging.join(&relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|source| BuiltinResourceError::Io {
                    operation: "create a staged builtin resource directory",
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            fs::write(&path, &contents).map_err(|source| BuiltinResourceError::Io {
                operation: "write a staged builtin resource file",
                path: path.clone(),
                source,
            })?;
        }
        Ok(())
    }
}

fn collect_embedded<E: Embed>(
    tree: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> std::result::Result<(), BuiltinResourceError> {
    let mut names: Vec<String> = E::iter().map(|name| name.into_owned()).collect();
    names.sort();
    for name in names {
        let relative = validate_bundled_path(&name)?;
        let asset = E::get(&name).ok_or_else(|| BuiltinResourceError::InvalidBundle {
            path: name.clone(),
            reason: "the embedded asset disappeared".to_owned(),
        })?;
        files.insert(format!("{tree}/{relative}"), asset.data.into_owned());
    }
    Ok(())
}

fn validate_bundled_path(raw: &str) -> std::result::Result<String, BuiltinResourceError> {
    let mut normalized = PathBuf::new();
    let mut depth = 0usize;
    for component in Path::new(raw).components() {
        let Component::Normal(part) = component else {
            return Err(BuiltinResourceError::InvalidBundle {
                path: raw.to_owned(),
                reason: "the path must stay relative and normalized".to_owned(),
            });
        };
        let part = part
            .to_str()
            .ok_or_else(|| BuiltinResourceError::InvalidBundle {
                path: raw.to_owned(),
                reason: "the path must be valid UTF-8".to_owned(),
            })?;
        normalized.push(part);
        depth += 1;
    }
    // Root-level files are legitimate: the instruction tree carries its own `manifest.toml`.
    if depth == 0 {
        return Err(BuiltinResourceError::InvalidBundle {
            path: raw.to_owned(),
            reason: "the path must name a file".to_owned(),
        });
    }
    Ok(normalized
        .to_str()
        .expect("validated UTF-8 bundled path")
        .replace('\\', "/"))
}

fn inspect(path: &Path) -> std::result::Result<Option<fs::Metadata>, BuiltinResourceError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(BuiltinResourceError::Inspect {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn ensure_real_directory(path: &Path) -> std::result::Result<(), BuiltinResourceError> {
    match inspect(path)? {
        Some(metadata) => {
            if is_link_or_reparse(&metadata) {
                return Err(BuiltinResourceError::UnsafePath {
                    path: path.to_path_buf(),
                });
            }
            if !metadata.is_dir() {
                return Err(BuiltinResourceError::NotADirectory {
                    path: path.to_path_buf(),
                });
            }
            Ok(())
        }
        None => fs::create_dir(path).map_err(|source| BuiltinResourceError::Io {
            operation: "create the builtin resource directory",
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn remove_tree(parent: &Path, target: &Path) -> std::result::Result<(), BuiltinResourceError> {
    let Some(metadata) = inspect(target)? else {
        return Ok(());
    };
    if is_link_or_reparse(&metadata) {
        return Err(BuiltinResourceError::UnsafePath {
            path: target.to_path_buf(),
        });
    }
    if metadata.is_dir() {
        remove_dir_all_no_follow(parent, target).map_err(|source| {
            BuiltinResourceError::PathSafety {
                operation: "remove a builtin resource directory tree",
                path: target.to_path_buf(),
                source,
            }
        })
    } else {
        fs::remove_file(target).map_err(|source| BuiltinResourceError::Io {
            operation: "remove a builtin resource file",
            path: target.to_path_buf(),
            source,
        })
    }
}

fn relative_key(root: &Path, path: &Path) -> std::result::Result<String, BuiltinResourceError> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| BuiltinResourceError::UnsupportedEntry {
            path: path.to_path_buf(),
        })?;
    Ok(relative
        .to_str()
        .ok_or_else(|| BuiltinResourceError::UnsupportedEntry {
            path: path.to_path_buf(),
        })?
        .replace('\\', "/"))
}

/// Reads one published tree without following any link.
fn read_tree(root: &Path, hash: bool) -> std::result::Result<DiskTree, BuiltinResourceError> {
    let mut tree = DiskTree::default();
    read_directory(root, root, hash, &mut tree)?;
    Ok(tree)
}

fn read_directory(
    root: &Path,
    directory: &Path,
    hash: bool,
    tree: &mut DiskTree,
) -> std::result::Result<(), BuiltinResourceError> {
    let entries = fs::read_dir(directory).map_err(|source| BuiltinResourceError::Io {
        operation: "read a builtin resource directory",
        path: directory.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| BuiltinResourceError::Io {
            operation: "read a builtin resource directory entry",
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let metadata =
            fs::symlink_metadata(&path).map_err(|source| BuiltinResourceError::Inspect {
                path: path.clone(),
                source,
            })?;
        if is_link_or_reparse(&metadata) {
            return Err(BuiltinResourceError::UnsafePath { path });
        }
        let relative = relative_key(root, &path)?;
        if metadata.is_dir() {
            tree.directories.insert(relative);
            read_directory(root, &path, hash, tree)?;
        } else if metadata.is_file() {
            let digest = if hash {
                let contents = fs::read(&path).map_err(|source| BuiltinResourceError::Io {
                    operation: "read a builtin resource file",
                    path: path.clone(),
                    source,
                })?;
                hex::encode(Sha256::digest(&contents))
            } else {
                String::new()
            };
            tree.files.insert(relative, digest);
        } else {
            return Err(BuiltinResourceError::UnsupportedEntry { path });
        }
    }
    Ok(())
}

fn load_published_catalog(
    instructions_dir: &Path,
) -> std::result::Result<Arc<crate::InstructionCatalog>, BuiltinResourceError> {
    crate::InstructionCatalog::load_from_dir(instructions_dir)
        .map(Arc::new)
        .map_err(|source| BuiltinResourceError::PublishedCatalog {
            path: instructions_dir.to_path_buf(),
            source,
        })
}

fn unique_suffix() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

fn create_staging(parent: &Path) -> std::result::Result<PathBuf, BuiltinResourceError> {
    let staging = parent.join(format!("{STAGING_PREFIX}{}", unique_suffix()));
    fs::create_dir(&staging).map_err(|source| BuiltinResourceError::Io {
        operation: "create the builtin resource staging directory",
        path: staging.clone(),
        source,
    })?;
    Ok(staging)
}

#[cfg(test)]
thread_local! {
    /// Per-test injection point for the single fallible step of the atomic swap.
    static FAIL_STAGING_PUBLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn arm_staging_publish_failure() {
    FAIL_STAGING_PUBLISH.with(|flag| flag.set(true));
}

fn rename_staging_into_place(staging: &Path, root: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_STAGING_PUBLISH.with(|flag| flag.replace(false)) {
        return Err(std::io::Error::other("injected staging publish failure"));
    }
    fs::rename(staging, root)
}

/// Removes leftovers of an interrupted publish and restores a published tree that never arrived.
fn recover_leftovers(parent: &Path, root: &Path) -> std::result::Result<(), BuiltinResourceError> {
    let entries = fs::read_dir(parent).map_err(|source| BuiltinResourceError::Io {
        operation: "read the Studio directory",
        path: parent.to_path_buf(),
        source,
    })?;
    let mut stagings = Vec::new();
    let mut backups = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| BuiltinResourceError::Io {
            operation: "read a Studio directory entry",
            path: parent.to_path_buf(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with(STAGING_PREFIX) {
            stagings.push(entry.path());
        } else if name.starts_with(BACKUP_PREFIX) {
            backups.push(entry.path());
        }
    }
    stagings.sort();
    backups.sort();
    if inspect(root)?.is_none() {
        while let Some(backup) = backups.pop() {
            let Some(metadata) = inspect(&backup)? else {
                continue;
            };
            if is_link_or_reparse(&metadata) {
                return Err(BuiltinResourceError::UnsafePath { path: backup });
            }
            fs::rename(&backup, root).map_err(|source| BuiltinResourceError::Io {
                operation: "restore the previous builtin resource tree",
                path: root.to_path_buf(),
                source,
            })?;
            tracing::warn!(
                root = %root.display(),
                "restored the previous builtin resource tree after an interrupted publish"
            );
            break;
        }
    }
    for path in stagings.into_iter().chain(backups) {
        remove_tree(parent, &path)?;
    }
    Ok(())
}

/// Moves the validated staging directory into place, keeping the previous tree recoverable.
fn publish(
    parent: &Path,
    root: &Path,
    staging: &Path,
) -> std::result::Result<(), BuiltinResourceError> {
    let backup = match inspect(root)? {
        Some(metadata) => {
            if is_link_or_reparse(&metadata) {
                return Err(BuiltinResourceError::UnsafePath {
                    path: root.to_path_buf(),
                });
            }
            if !metadata.is_dir() {
                return Err(BuiltinResourceError::NotADirectory {
                    path: root.to_path_buf(),
                });
            }
            let backup = parent.join(format!("{BACKUP_PREFIX}{}", unique_suffix()));
            fs::rename(root, &backup).map_err(|source| BuiltinResourceError::Io {
                operation: "move the previous builtin resource tree aside",
                path: root.to_path_buf(),
                source,
            })?;
            Some(backup)
        }
        None => None,
    };
    match rename_staging_into_place(staging, root) {
        Ok(()) => {
            if let Some(backup) = backup {
                remove_tree(parent, &backup)?;
            }
            Ok(())
        }
        Err(source) => {
            if let Some(backup) = &backup {
                let _ = fs::rename(backup, root);
            }
            Err(BuiltinResourceError::Io {
                operation: "publish the staged builtin resource tree",
                path: root.to_path_buf(),
                source,
            })
        }
    }
}

fn cleanup_legacy_system_skills(
    paths: &StudioPaths,
) -> std::result::Result<(), BuiltinResourceError> {
    let legacy = paths.legacy_system_skills_dir();
    let Some(metadata) = inspect(&legacy)? else {
        return Ok(());
    };
    if is_link_or_reparse(&metadata) {
        tracing::warn!(
            path = %legacy.display(),
            "the legacy bundled system Skills directory is a symbolic link or reparse point; left untouched"
        );
        return Ok(());
    }
    let Some(parent) = legacy.parent() else {
        return Ok(());
    };
    // The parent must itself be a real directory, otherwise removal would escape the Studio home.
    match inspect(parent)? {
        Some(parent_metadata)
            if !is_link_or_reparse(&parent_metadata) && parent_metadata.is_dir() => {}
        _ => {
            tracing::warn!(
                path = %parent.display(),
                "the legacy bundled system Skills parent is not a real directory; left untouched"
            );
            return Ok(());
        }
    }
    remove_tree(parent, &legacy)?;
    tracing::info!(
        path = %legacy.display(),
        "removed the pre-#848 bundled system Skills directory"
    );
    Ok(())
}

fn refresh(
    paths: &StudioPaths,
    root: &Path,
    instructions_dir: &Path,
) -> std::result::Result<(), BuiltinResourceError> {
    let home = paths.home();
    if inspect(home)?.is_none() {
        fs::create_dir_all(home).map_err(|source| BuiltinResourceError::Io {
            operation: "create the Studio home directory",
            path: home.to_path_buf(),
            source,
        })?;
    }
    let parent = root
        .parent()
        .expect("the builtin resource root always has a parent");
    ensure_real_directory(parent)?;
    recover_leftovers(parent, root)?;

    let bundle = Bundle::load()?;
    let expected = bundle.expected_tree();
    if published_tree_matches(root, &expected)? {
        match load_published_catalog(instructions_dir) {
            Ok(_) => {
                tracing::info!(
                    cache_hit = true,
                    root = %root.display(),
                    "the published builtin resources already match the bundled generation"
                );
                // The tree is already the bundled generation, so this startup is still a
                // successful Refresh; the pre-#848 discovery directory must not survive it.
                cleanup_legacy_system_skills(paths)?;
                return Ok(());
            }
            Err(error) => tracing::warn!(
                %error,
                "the published builtin instruction catalog is unusable; republishing the bundle"
            ),
        }
    }

    let staging = create_staging(parent)?;
    let published = (|| {
        bundle.write_into(&staging)?;
        let staged_instructions = staging.join(INSTRUCTIONS_TREE);
        crate::InstructionCatalog::load_from_dir(&staged_instructions).map_err(|source| {
            BuiltinResourceError::BundledCatalog {
                path: staged_instructions.clone(),
                source,
            }
        })?;
        publish(parent, root, &staging)
    })();
    if published.is_err() {
        let _ = remove_tree(parent, &staging);
    }
    published?;
    cleanup_legacy_system_skills(paths)?;
    Ok(())
}

fn published_tree_matches(
    root: &Path,
    expected: &DiskTree,
) -> std::result::Result<bool, BuiltinResourceError> {
    let Some(metadata) = inspect(root)? else {
        return Ok(false);
    };
    if is_link_or_reparse(&metadata) {
        return Err(BuiltinResourceError::UnsafePath {
            path: root.to_path_buf(),
        });
    }
    if !metadata.is_dir() {
        return Err(BuiltinResourceError::NotADirectory {
            path: root.to_path_buf(),
        });
    }
    Ok(read_tree(root, true)? == *expected)
}

/// Reads the already published tree; nothing is created, repaired or removed.
fn preserve(
    root: &Path,
    instructions_dir: &Path,
    skills_dir: &Path,
) -> std::result::Result<Arc<crate::InstructionCatalog>, BuiltinResourceError> {
    for directory in [root, instructions_dir, skills_dir] {
        if inspect(directory)?.is_none() {
            return Err(BuiltinResourceError::PreserveMissing {
                path: directory.to_path_buf(),
            });
        }
        let metadata = inspect(directory)?.expect("inspected above");
        if is_link_or_reparse(&metadata) {
            return Err(BuiltinResourceError::PreserveRejected {
                path: directory.to_path_buf(),
                reason: "symbolic links and reparse points are not allowed".to_owned(),
            });
        }
        if !metadata.is_dir() {
            return Err(BuiltinResourceError::PreserveRejected {
                path: directory.to_path_buf(),
                reason: "the path is not a directory".to_owned(),
            });
        }
    }
    read_tree(root, false).map_err(|error| match error {
        BuiltinResourceError::UnsafePath { path } => BuiltinResourceError::PreserveRejected {
            path,
            reason: "symbolic links and reparse points are not allowed".to_owned(),
        },
        BuiltinResourceError::UnsupportedEntry { path } => BuiltinResourceError::PreserveRejected {
            path,
            reason: "the entry is neither a regular file nor a directory".to_owned(),
        },
        other => other,
    })?;
    crate::InstructionCatalog::load_from_dir(instructions_dir)
        .map(Arc::new)
        .map_err(|source| BuiltinResourceError::PreserveCatalog {
            path: instructions_dir.to_path_buf(),
            source,
        })
}
