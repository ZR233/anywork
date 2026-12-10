#[cfg(test)]
pub use pl_studio_storage::paths::SessionPaths;
pub use pl_studio_storage::paths::StudioPaths;
use std::path::Path;

#[cfg(test)]
pub(crate) use pl_studio_storage::sqlite_file::{SqliteFileMode, sqlite_file_options};

pub fn project_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}
