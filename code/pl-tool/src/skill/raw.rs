//! Shared loader for host-owned `<name>/SKILL.md` document trees.
//!
//! Instruction documents reuse the Skill document format without any Skill
//! catalog, activation, permission or invocation semantics. Callers pass a
//! trusted root they own; this module guarantees that every path it reads is a
//! real (non-link) entry strictly inside that root and that each document is
//! complete and named exactly after its directory.

use std::collections::BTreeMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pl_protocol::{PureError, Result};
use sha2::{Digest, Sha256};

use crate::workspace::path_safety::is_link_or_reparse;

/// One validated document loaded from `<trusted_root>/<name>/SKILL.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDocument {
    pub name: String,
    pub metadata: pl_skill_core::SkillFrontmatter,
    /// Trimmed markdown body without frontmatter.
    pub body: Arc<str>,
    /// Exact file content, including frontmatter, that `revision` hashes.
    pub raw_content: Arc<str>,
    /// Lowercase SHA-256 hex of the `raw_content` bytes.
    pub revision: String,
    pub directory: PathBuf,
    pub file_path: PathBuf,
}

/// Reads and validates `<trusted_root>/<dir_name>/SKILL.md`.
///
/// # Errors
///
/// Returns an error when `dir_name` is not a safe single-segment name, the
/// trusted root, the document directory or the file is missing, a symbolic
/// link or Windows reparse point, a canonical path escapes the trusted root,
/// the file is not UTF-8, or the document fails
/// [`pl_skill_core::parse_validated_document`].
pub fn read_raw_document_at(trusted_root: &Path, dir_name: &str) -> Result<RawDocument> {
    pl_skill_core::validate_document_name(dir_name).map_err(|error| {
        config_error(format!(
            "invalid raw document name '{dir_name}': {}",
            error.message()
        ))
    })?;
    let canonical_root = canonical_trusted_root(trusted_root)?;
    let directory = trusted_root.join(dir_name);
    let file_path = directory.join(pl_skill_core::SKILL_FILE_NAME);

    let directory_metadata = require_real_entry(&directory, "raw document directory")?;
    if !directory_metadata.is_dir() {
        return Err(config_error(format!(
            "raw document directory is not a directory: {}",
            directory.display()
        )));
    }
    let file_metadata = require_real_entry(&file_path, "raw document file")?;
    if !file_metadata.is_file() {
        return Err(config_error(format!(
            "raw document file is not a regular file: {}",
            file_path.display()
        )));
    }

    let canonical_directory = canonicalize(&directory)?;
    let canonical_file = canonicalize(&file_path)?;
    ensure_within(&canonical_root, &canonical_directory, &directory)?;
    ensure_within(&canonical_directory, &canonical_file, &file_path)?;

    let raw_content = Arc::<str>::from(std::fs::read_to_string(&file_path).map_err(|error| {
        config_error(format!(
            "failed to read raw document {}: {error}",
            file_path.display()
        ))
    })?);
    let revision = content_revision(&raw_content);
    let document =
        pl_skill_core::parse_validated_document(&raw_content, Some(dir_name)).map_err(|error| {
            config_error(format!(
                "invalid raw document {}: {}",
                file_path.display(),
                error.message()
            ))
        })?;
    Ok(RawDocument {
        name: document.frontmatter.name.clone(),
        metadata: document.frontmatter,
        body: Arc::from(document.body.trim()),
        raw_content,
        revision,
        directory,
        file_path,
    })
}

/// Lists the immediate subdirectory names of `trusted_root` in sorted order.
///
/// Regular files directly under the root, such as a manifest, are ignored.
/// Every other entry, including any symbolic link or Windows reparse point, is
/// an error.
///
/// # Errors
///
/// Returns an error when the root is missing, linked or not a directory, an
/// entry cannot be inspected, is a link, is neither a regular file nor a
/// directory, or has a name that is not valid UTF-8.
pub fn scan_raw_document_dirs(trusted_root: &Path) -> Result<Vec<String>> {
    require_real_directory(trusted_root, "trusted root")?;
    let mut names = Vec::new();
    let entries = std::fs::read_dir(trusted_root).map_err(|error| {
        config_error(format!(
            "failed to read trusted root {}: {error}",
            trusted_root.display()
        ))
    })?;
    for entry in entries {
        let path = entry
            .map_err(|error| {
                config_error(format!(
                    "failed to read trusted root {}: {error}",
                    trusted_root.display()
                ))
            })?
            .path();
        let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
            config_error(format!(
                "failed to inspect trusted root entry {}: {error}",
                path.display()
            ))
        })?;
        if is_link_or_reparse(&metadata) {
            return Err(config_error(format!(
                "trusted root entry is a symbolic link or Windows reparse point: {}",
                path.display()
            )));
        }
        if metadata.is_dir() {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .ok_or_else(|| {
                    config_error(format!(
                        "trusted root contains a directory without a valid UTF-8 name: {}",
                        path.display()
                    ))
                })?;
            names.push(name.to_string());
        } else if !metadata.is_file() {
            return Err(config_error(format!(
                "trusted root entry is neither a regular file nor a directory: {}",
                path.display()
            )));
        }
    }
    names.sort();
    Ok(names)
}

/// Loads every immediate `<name>/SKILL.md` document under `trusted_root`, keyed by name.
///
/// # Errors
///
/// Returns an error when the directory scan or any single document fails
/// [`read_raw_document_at`]; nothing is returned partially.
pub fn scan_raw_documents(trusted_root: &Path) -> Result<BTreeMap<String, RawDocument>> {
    scan_raw_document_dirs(trusted_root)?
        .into_iter()
        .map(|dir_name| {
            let document = read_raw_document_at(trusted_root, &dir_name)?;
            Ok((document.name.clone(), document))
        })
        .collect()
}

/// Returns the lowercase SHA-256 hex digest of the UTF-8 bytes of `content`.
pub fn content_revision(content: &str) -> String {
    hex::encode(Sha256::digest(content.as_bytes()))
}

/// Returns the metadata of an existing, unlinked directory at `path`.
pub(crate) fn require_real_directory(path: &Path, label: &str) -> Result<Metadata> {
    let metadata = require_real_entry(path, label)?;
    if !metadata.is_dir() {
        return Err(config_error(format!(
            "{label} is not a directory: {}",
            path.display()
        )));
    }
    Ok(metadata)
}

fn canonical_trusted_root(trusted_root: &Path) -> Result<PathBuf> {
    require_real_directory(trusted_root, "trusted root")?;
    canonicalize(trusted_root)
}

fn require_real_entry(path: &Path, label: &str) -> Result<Metadata> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if is_link_or_reparse(&metadata) => Err(config_error(format!(
            "{label} is a symbolic link or Windows reparse point: {}",
            path.display()
        ))),
        Ok(metadata) => Ok(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(config_error(format!(
            "{label} is missing: {}",
            path.display()
        ))),
        Err(error) => Err(config_error(format!(
            "failed to inspect {label} '{}': {error}",
            path.display()
        ))),
    }
}

fn canonicalize(path: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(path).map_err(|error| {
        config_error(format!(
            "failed to canonicalize '{}': {error}",
            path.display()
        ))
    })
}

fn ensure_within(root: &Path, candidate: &Path, display: &Path) -> Result<()> {
    if candidate.starts_with(root) {
        Ok(())
    } else {
        Err(config_error(format!(
            "path '{}' escapes its trusted root '{}'",
            display.display(),
            root.display()
        )))
    }
}

fn config_error(message: impl Into<String>) -> PureError {
    PureError::ConfigError(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE: &str = "---\nname: {name}\ndescription:  {name} description  \n---\n\n# {name}\n\nBody of {name}.\n";

    fn write_document(root: &Path, dir_name: &str, frontmatter_name: &str) -> PathBuf {
        let directory = root.join(dir_name);
        std::fs::create_dir_all(&directory).unwrap();
        let file_path = directory.join(pl_skill_core::SKILL_FILE_NAME);
        std::fs::write(&file_path, TEMPLATE.replace("{name}", frontmatter_name)).unwrap();
        file_path
    }

    #[test]
    fn read_raw_document_returns_validated_fields_and_revision() {
        let root = tempfile::tempdir().unwrap();
        let file_path = write_document(root.path(), "host-contract", "host-contract");
        let document = read_raw_document_at(root.path(), "host-contract").unwrap();
        assert_eq!(document.name, "host-contract");
        assert_eq!(document.metadata.name, "host-contract");
        assert_eq!(document.metadata.description, "host-contract description");
        assert_eq!(&*document.body, "# host-contract\n\nBody of host-contract.");
        assert_eq!(
            &*document.raw_content,
            TEMPLATE.replace("{name}", "host-contract").as_str()
        );
        assert_eq!(document.revision, content_revision(&document.raw_content));
        assert_eq!(document.revision.len(), 64);
        assert!(
            document
                .revision
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_eq!(document.directory, root.path().join("host-contract"));
        assert_eq!(document.file_path, file_path);
    }

    #[test]
    fn read_raw_document_rejects_unsafe_directory_names() {
        let root = tempfile::tempdir().unwrap();
        write_document(root.path(), "inside", "inside");
        for dir_name in [
            "../inside",
            "inside/SKILL.md",
            ".",
            "..",
            "",
            "a\\b",
            "Bad Name",
        ] {
            assert!(
                read_raw_document_at(root.path(), dir_name).is_err(),
                "{dir_name:?}"
            );
        }
    }

    #[test]
    fn read_raw_document_rejects_incomplete_or_mismatched_documents() {
        let root = tempfile::tempdir().unwrap();
        assert!(read_raw_document_at(root.path(), "missing").is_err());
        std::fs::create_dir_all(root.path().join("no-file")).unwrap();
        assert!(read_raw_document_at(root.path(), "no-file").is_err());
        std::fs::create_dir_all(
            root.path()
                .join("directory-file")
                .join(pl_skill_core::SKILL_FILE_NAME),
        )
        .unwrap();
        assert!(read_raw_document_at(root.path(), "directory-file").is_err());
        write_document(root.path(), "role-main", "Role-Main");
        assert!(read_raw_document_at(root.path(), "role-main").is_err());
        let directory = root.path().join("binary");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join(pl_skill_core::SKILL_FILE_NAME),
            [0xFF, 0xFE, 0x00],
        )
        .unwrap();
        assert!(read_raw_document_at(root.path(), "binary").is_err());
    }

    #[test]
    fn read_raw_document_rejects_missing_or_non_directory_roots() {
        let root = tempfile::tempdir().unwrap();
        assert!(read_raw_document_at(&root.path().join("missing"), "doc").is_err());
        let file = root.path().join("file");
        std::fs::write(&file, "not a directory\n").unwrap();
        assert!(read_raw_document_at(&file, "doc").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn raw_loader_rejects_symbolic_links() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = write_document(outside.path(), "escaped", "escaped");

        let linked_root = root.path().join("linked-root");
        symlink(outside.path(), &linked_root).unwrap();
        assert!(read_raw_document_at(&linked_root, "escaped").is_err());
        assert!(scan_raw_document_dirs(&linked_root).is_err());

        symlink(
            outside.path().join("escaped"),
            root.path().join("linked-dir"),
        )
        .unwrap();
        assert!(read_raw_document_at(root.path(), "linked-dir").is_err());
        assert!(scan_raw_document_dirs(root.path()).is_err());

        let linked_file_dir = root.path().join("linked-file");
        std::fs::create_dir_all(&linked_file_dir).unwrap();
        symlink(
            &outside_file,
            linked_file_dir.join(pl_skill_core::SKILL_FILE_NAME),
        )
        .unwrap();
        assert!(read_raw_document_at(root.path(), "linked-file").is_err());
    }

    #[test]
    fn scan_lists_sorted_directories_and_ignores_regular_files() {
        let root = tempfile::tempdir().unwrap();
        write_document(root.path(), "zeta", "zeta");
        write_document(root.path(), "alpha", "alpha");
        write_document(root.path(), "Beta", "Beta");
        std::fs::write(root.path().join("manifest.toml"), "schema_version = 1\n").unwrap();
        std::fs::write(root.path().join(".hidden"), "ignored regular file\n").unwrap();

        assert_eq!(
            scan_raw_document_dirs(root.path()).unwrap(),
            ["Beta", "alpha", "zeta"]
        );
        let documents = scan_raw_documents(root.path()).unwrap();
        assert_eq!(
            documents.keys().map(String::as_str).collect::<Vec<_>>(),
            ["Beta", "alpha", "zeta"]
        );
        assert_eq!(&*documents["alpha"].body, "# alpha\n\nBody of alpha.");
    }

    #[test]
    fn scan_rejects_missing_or_non_directory_roots() {
        let root = tempfile::tempdir().unwrap();
        assert!(scan_raw_document_dirs(&root.path().join("missing")).is_err());
        let file = root.path().join("file");
        std::fs::write(&file, "not a directory\n").unwrap();
        assert!(scan_raw_document_dirs(&file).is_err());
    }

    #[test]
    fn scan_documents_fails_when_any_document_is_invalid() {
        let root = tempfile::tempdir().unwrap();
        write_document(root.path(), "valid", "valid");
        write_document(root.path(), "mismatch", "other-name");
        assert!(scan_raw_documents(root.path()).is_err());
    }

    #[test]
    fn content_revision_is_a_lowercase_sha256_hex() {
        assert_eq!(
            content_revision(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(content_revision("a"), content_revision("a"));
        assert_ne!(content_revision("a"), content_revision("b"));
    }
}
