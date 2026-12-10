#[cfg(test)]
pub use pl_studio_storage::paths::SessionPaths;
pub use pl_studio_storage::paths::StudioPaths;
#[cfg(test)]
pub use pl_studio_storage::storage_paths::storage_key;
use std::path::Path;

/// SQLite uses the full database name as the prefix for its WAL and SHM sidecars.
#[cfg(test)]
pub(crate) use pl_studio_storage::sqlite_file::sqlite_family_paths;

#[cfg(test)]
pub(crate) use pl_studio_storage::sqlite_file::{SqliteFileMode, sqlite_file_options};

pub fn project_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}
