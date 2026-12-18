use std::path::Path;

use super::{PathSafetyError, metadata_if_real, validate_existing_path};

/// Removes one real directory below its trusted root. The standard library owns
/// recursive traversal and does not follow child symbolic links or junctions.
pub fn remove_dir_all_no_follow(root: &Path, target: &Path) -> Result<(), PathSafetyError> {
    remove_dir_all_inner(root, target, false)
}

/// Removes one real directory below its trusted root, clearing read-only attributes on
/// real entries inside the tree when needed (never following symbolic links or junctions).
pub fn remove_dir_all_no_follow_force(root: &Path, target: &Path) -> Result<(), PathSafetyError> {
    remove_dir_all_inner(root, target, true)
}

fn remove_dir_all_inner(root: &Path, target: &Path, force: bool) -> Result<(), PathSafetyError> {
    validate_existing_path(root, target)?;
    let metadata = metadata_if_real(target)?.ok_or_else(|| PathSafetyError::LinkOrReparse {
        path: target.to_path_buf(),
    })?;
    if !metadata.is_dir() {
        return Err(PathSafetyError::io(
            "inspect removal directory",
            target,
            std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                "target is not a directory",
            ),
        ));
    }
    match std::fs::remove_dir_all(target) {
        Ok(()) => Ok(()),
        Err(source) if force && source.kind() == std::io::ErrorKind::PermissionDenied => {
            make_tree_writable_no_follow(target);
            std::fs::remove_dir_all(target).map_err(|retry| PathSafetyError::Io {
                operation: "remove directory tree",
                path: target.to_path_buf(),
                removal_started: retry.kind() != std::io::ErrorKind::NotFound,
                source: retry,
            })
        }
        Err(source) => Err(PathSafetyError::Io {
            operation: "remove directory tree",
            path: target.to_path_buf(),
            // remove_dir_all documents NotFound as having performed no removal.
            removal_started: source.kind() != std::io::ErrorKind::NotFound,
            source,
        }),
    }
}

/// Best-effort clears read-only permissions on real directories and files inside `root`
/// without ever following symbolic links or Windows reparse points.
fn make_tree_writable_no_follow(root: &Path) {
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(Some(metadata)) = metadata_if_real(&dir) else {
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        set_writable(&dir, &metadata, true);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(Some(child)) = metadata_if_real(&path) else {
                continue;
            };
            if child.is_dir() {
                dirs.push(path);
            } else {
                set_writable(&path, &child, false);
            }
        }
    }
}

#[cfg(unix)]
fn set_writable(path: &Path, metadata: &std::fs::Metadata, is_dir: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = metadata.permissions().mode();
    let required = if is_dir { 0o700 } else { 0o200 };
    if mode & required != required {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | required));
    }
}

#[cfg(not(unix))]
fn set_writable(path: &Path, metadata: &std::fs::Metadata, _is_dir: bool) {
    let mut permissions = metadata.permissions();
    if permissions.readonly() {
        #[allow(
            clippy::permissions_set_readonly_false,
            reason = "Unix uses owner-only permission bits in the separate Unix implementation"
        )]
        permissions.set_readonly(false);
        let _ = std::fs::set_permissions(path, permissions);
    }
}

/// Keeps validation and the complete standard-library traversal in one blocking
/// operation rather than dispatching a filesystem task for every child entry.
pub async fn remove_dir_all_no_follow_async(
    root: &Path,
    target: &Path,
) -> Result<(), PathSafetyError> {
    let root = root.to_owned();
    let target = target.to_owned();
    let error_path = target.clone();
    tokio::task::spawn_blocking(move || remove_dir_all_no_follow(&root, &target))
        .await
        .map_err(|source| PathSafetyError::Io {
            operation: "join directory removal",
            path: error_path,
            source: std::io::Error::other(source),
            removal_started: true,
        })?
}
