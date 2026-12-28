//! Blocking work only. No user or provider data is used to construct file names.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use uuid::Uuid;

const RETENTION: Duration = Duration::from_secs(48 * 3600);
const MAX_TOTAL: u64 = 512 * 1024 * 1024;
const PREFIX: &str = "anywork-http-attempt-";

pub(super) fn save(root: &Path, record: &[u8]) -> io::Result<()> {
    if record.len() > super::MAX_RECORD {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    // Serialize bounded blocking writers, and protect the quota across processes.
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER.lock().unwrap_or_else(|error| error.into_inner());
    let directory = private_directory(root)?;
    let _lease = lease(&directory)?;
    prune(
        &directory,
        SystemTime::now(),
        MAX_TOTAL - record.len() as u64,
    )?;
    let path = directory.join(format!("{PREFIX}{}.json", Uuid::new_v4()));
    let mut file = private_options().create_new(true).open(&path)?;
    if let Err(error) = file.write_all(record).and_then(|()| file.flush()) {
        drop(file);
        fs::remove_file(&path)?;
        return Err(error);
    }
    Ok(())
}

fn private_options() -> OpenOptions {
    let mut options = File::options();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes junctions and other reparse points.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}

fn private_directory(root: &Path) -> io::Result<PathBuf> {
    let denied = io::ErrorKind::PermissionDenied;
    if !root.is_absolute() {
        return Err(denied.into());
    }
    let directory = root.join("http-failures");
    let mut path = PathBuf::new();
    for part in directory.components() {
        #[cfg(windows)]
        if let Component::Prefix(prefix) = part
            && !matches!(
                prefix.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            )
        {
            return Err(denied.into());
        }
        if part == Component::ParentDir {
            return Err(denied.into());
        }
        path.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let builder = fs::DirBuilder::new();
                #[cfg(unix)]
                let mut builder = builder;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder.create(&path)?;
                fs::symlink_metadata(&path)?
            }
            Err(e) => return Err(e),
        };
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(denied.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mode = metadata.mode();
            if (path == directory && mode & 0o077 != 0)
                || (mode & 0o022 != 0 && (path == root || mode & 0o1000 == 0))
            {
                return Err(denied.into());
            }
        }
    }
    Ok(directory)
}

fn lease(directory: &Path) -> io::Result<File> {
    let path = directory.join(".writer.lock");
    let file = match private_options().create_new(true).open(&path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.is_file() || is_link(&metadata) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            private_options().open(&path)?
        }
        result => result?,
    };
    file.try_lock().map_err(io::Error::other)?;
    Ok(file)
}

fn managed(path: &Path) -> bool {
    let Some(id) = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(PREFIX))
        .and_then(|name| name.strip_suffix(".json"))
    else {
        return false;
    };
    Uuid::try_parse(id)
        .is_ok_and(|parsed| parsed.get_version_num() == 4 && parsed.to_string() == id)
}

fn prune(directory: &Path, now: SystemTime, budget: u64) -> io::Result<()> {
    let mut records = Vec::new();
    let mut total = 0u64;
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if !managed(&path) {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_file() || is_link(&metadata) {
            continue;
        }
        let modified = metadata.modified()?;
        if now
            .duration_since(modified)
            .is_ok_and(|age| age >= RETENTION)
        {
            fs::remove_file(path)?;
            continue;
        }
        // Bound directory indexing independently of file size (including empty files).
        if records.len() >= 65_536 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        total = total.saturating_add(metadata.len());
        records.push((modified, path, metadata.len()));
    }
    records.sort_unstable_by_key(|record| record.0);
    for (_, path, size) in records {
        if total <= budget {
            break;
        }
        fs::remove_file(path)?;
        total -= size;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn private_tempdir() -> tempfile::TempDir {
    let builder = tempfile::Builder::new();
    #[cfg(unix)]
    let mut builder = builder;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir().unwrap()
}

#[cfg(test)]
mod tests {
    use super::{PREFIX, RETENTION, private_directory, private_tempdir, prune, save};
    use std::fs;
    use std::time::{Duration, SystemTime};
    use uuid::Uuid;

    #[test]
    fn retention_and_quota_only_prune_managed_files() {
        let temp = private_tempdir();
        let root = temp.path().canonicalize().unwrap();
        let directory = private_directory(&root).unwrap();
        let now = SystemTime::now();
        let names = [RETENTION, Duration::from_secs(30), Duration::from_secs(10)].map(|age| {
            let path = directory.join(format!("{PREFIX}{}.json", Uuid::new_v4()));
            fs::write(&path, b"data").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(now - age)
                .unwrap();
            path
        });
        let unrelated = directory.join(format!("attempt-{}.json", Uuid::new_v4()));
        fs::write(&unrelated, b"user").unwrap();
        prune(&directory, now, 8).unwrap();
        assert!(!names[0].exists() && names[1].exists());
        prune(&directory, now, 4).unwrap();
        assert!(!names[1].exists() && names[2].exists());
        assert_eq!(fs::read(&unrelated).unwrap(), b"user");
        save(&root, b"{}").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(root.metadata().unwrap().permissions().mode() & 0o077, 0);
            assert_eq!(
                directory.metadata().unwrap().permissions().mode() & 0o077,
                0
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn capture_rejects_linked_directories_and_preserves_link_targets() {
        use std::os::unix::fs::symlink;
        let temp = private_tempdir();
        let root = temp.path().canonicalize().unwrap();
        let linked = root.join("linked");
        symlink(&root, &linked).unwrap();
        assert!(save(&linked, b"{}").is_err());
        let directory = private_directory(&root).unwrap();
        let link = directory.join(format!("{PREFIX}{}.json", Uuid::new_v4()));
        let target = root.join("unrelated");
        fs::write(&target, b"keep").unwrap();
        symlink(&target, &link).unwrap();
        prune(&directory, SystemTime::now(), 0).unwrap();
        assert!(link.is_symlink());
        symlink(&target, directory.join(".writer.lock")).unwrap();
        assert!(save(&root, b"{}").is_err());
        assert_eq!(fs::read(target).unwrap(), b"keep");
    }
}
