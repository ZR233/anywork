use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::StudioStartupRecovery;

const V2_MEMBERS: [&str; 4] = ["config.toml", "agents", "v2", "studio/v2"];
const CURRENT_MEMBERS: [&str; 4] = ["config.toml", "agents", "data", "storage-migration.toml"];
// An unpublished attempt may straddle the v2→current upgrade of an older recovery record.
const ATTEMPT_MEMBERS: [&str; 6] = [
    "config.toml",
    "agents",
    "v2",
    "studio/v2",
    "data",
    "storage-migration.toml",
];
// A recovery owns the complete unpublished layout operation as well as current data.
// Preserve opaque journals with their sources and candidates; never interpret them as defaults.
const RECOVERY_MEMBERS: [&str; 10] = [
    "config.toml",
    "agents",
    "modes",
    "mcp",
    "v2",
    "studio/v2",
    "data",
    "storage-migration.toml",
    "migration-backups",
    "skills",
];
fn legacy_members_version() -> u32 {
    1
}
fn member_names(version: u32) -> Result<&'static [&'static str]> {
    match version {
        1 => Ok(&V2_MEMBERS),
        2 => Ok(&CURRENT_MEMBERS),
        3 => Ok(&ATTEMPT_MEMBERS),
        4 => Ok(&RECOVERY_MEMBERS),
        _ => anyhow::bail!("unknown recovery member layout"),
    }
}
const JOURNAL: &str = "startup-recovery.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Moving,
    BackedUp,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum MoveState {
    Absent,
    Pending,
    Moved,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ArchivePass {
    #[serde(default = "legacy_members_version")]
    member_version: u32,
    directory: String,
    members: Vec<MoveState>,
    directories: Vec<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    version: u32,
    id: String,
    reason: String,
    created_at: i64,
    phase: Phase,
    original: ArchivePass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interrupted: Option<ArchivePass>,
}

pub(in crate::studio) struct StartupBackup {
    home: PathBuf,
    record: Record,
}

impl StartupBackup {
    pub(in crate::studio) fn recovery_required(home: &Path) -> Result<bool> {
        Ok(read_record(home)?.is_some_and(|record| record.phase != Phase::Completed))
    }

    pub(in crate::studio) fn resume(home: &Path) -> Result<Option<Self>> {
        let path = home.join(JOURNAL);
        let Some(mut record) = read_record(home)? else {
            return Ok(None);
        };
        if record.phase == Phase::Completed {
            std::fs::remove_file(path)?;
            return Ok(None);
        }
        ensure_no_credential_transactions(home, &record)?;
        record.version = 2;
        let mut backup = Self {
            home: home.to_owned(),
            record,
        };
        check_ancestors(home, &backup.root().join("recovery.toml"))?;
        ensure!(
            metadata(&backup.root())?.is_some_and(|meta| meta.is_dir()),
            "startup backup directory is missing"
        );
        backup.move_original()?;
        backup.verify_original()?;
        // A completed backup can be followed by an interrupted, unpublished default attempt.
        // Preserve that attempt separately; never treat its bytes as the original installation.
        if backup.record.interrupted.is_none() {
            backup.record.interrupted = Some(inventory(
                home,
                crate::studio::ids::new_id("interrupted"),
                4,
            )?);
            backup.persist()?;
        }
        backup.move_interrupted()?;
        Ok(Some(backup))
    }

    pub(in crate::studio) fn begin(home: &Path, reason: String) -> Result<Self> {
        check_ancestors(home, &home.join(JOURNAL))?;
        ensure!(
            !home.join(JOURNAL).try_exists()?,
            "startup recovery journal already exists"
        );
        let record = Record {
            version: 2,
            id: crate::studio::ids::new_id("recovery"),
            reason,
            created_at: crate::studio::unix_seconds(),
            phase: Phase::Moving,
            original: inventory(home, "original".into(), 4)?,
            interrupted: None,
        };
        ensure_no_credential_transactions(home, &record)?;
        let mut backup = Self {
            home: home.to_owned(),
            record,
        };
        check_ancestors(home, &backup.root().join("recovery.toml"))?;
        std::fs::create_dir_all(home.join("startup-backups"))?;
        std::fs::create_dir(backup.root())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(backup.root(), std::fs::Permissions::from_mode(0o700))?;
        }
        backup.persist()?;
        backup.move_original()?;
        Ok(backup)
    }

    pub(in crate::studio) fn report(&self) -> StudioStartupRecovery {
        StudioStartupRecovery {
            backup_path: self.root().to_string_lossy().into_owned(),
            reason: self.record.reason.clone(),
            created_at: self.record.created_at,
        }
    }

    pub(in crate::studio) fn complete(&mut self) -> Result<()> {
        self.record.phase = Phase::Completed;
        self.persist()?;
        // The completed pointer is harmless if removal fails; the next launch removes it.
        if let Err(error) = std::fs::remove_file(self.home.join(JOURNAL)) {
            tracing::warn!(%error, "completed startup recovery journal retained");
        }
        Ok(())
    }

    fn root(&self) -> PathBuf {
        self.home.join("startup-backups").join(&self.record.id)
    }

    fn persist(&self) -> Result<()> {
        for path in [self.home.join(JOURNAL), self.root().join("recovery.toml")] {
            check_ancestors(&self.home, &path)?;
            metadata(&path)?;
        }
        let content = toml::to_string_pretty(&self.record)?;
        pl_tool::workspace::write_file_atomically(&self.home.join(JOURNAL), content.as_bytes())?;
        pl_tool::workspace::write_file_atomically(
            &self.root().join("recovery.toml"),
            content.as_bytes(),
        )?;
        sync_ancestors(&self.home, &self.root().join("recovery.toml"))?;
        Ok(())
    }

    fn move_original(&mut self) -> Result<()> {
        if self.record.phase != Phase::Moving {
            return Ok(());
        }
        for index in 0..member_names(self.record.original.member_version)?.len() {
            move_member(&self.home, &self.root(), &mut self.record.original, index)?;
            self.persist()?;
        }
        self.record.phase = Phase::BackedUp;
        self.persist()
    }

    fn move_interrupted(&mut self) -> Result<()> {
        let root = self.root();
        for index in 0..self
            .record
            .interrupted
            .as_ref()
            .map_or(0, |pass| pass.members.len())
        {
            if let Some(pass) = &mut self.record.interrupted {
                move_member(&self.home, &root, pass, index)?;
            }
            self.persist()?;
        }
        self.record.interrupted = None;
        self.persist()
    }

    fn verify_original(&self) -> Result<()> {
        for (index, member) in member_names(self.record.original.member_version)?
            .iter()
            .enumerate()
        {
            let target = self.root().join("original").join(member);
            check_ancestors(&self.home, &target)?;
            let meta = metadata(&target)?;
            match self.record.original.members[index] {
                MoveState::Absent => ensure!(meta.is_none(), "unexpected backup member"),
                MoveState::Moved => ensure!(
                    meta.is_some_and(
                        |meta| meta.is_dir() == self.record.original.directories[index]
                    ),
                    "backup member is missing or changed"
                ),
                MoveState::Pending => anyhow::bail!("backup is incomplete"),
            }
        }
        Ok(())
    }
}

fn read_record(home: &Path) -> Result<Option<Record>> {
    let path = home.join(JOURNAL);
    check_ancestors(home, &path)?;
    metadata(&path)?;
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let record: Record = toml::from_str(&content)
        .context("invalid startup recovery journal; preserving recovery state")?;
    ensure!(
        matches!(record.version, 1 | 2) && valid_id(&record.id),
        "unsupported startup recovery journal"
    );
    validate_pass(&record.original)?;
    ensure!(
        record.original.directory == "original",
        "invalid original backup directory"
    );
    if let Some(pass) = &record.interrupted {
        validate_pass(pass)?;
    }
    Ok(Some(record))
}

pub(crate) fn validate_credential_recovery(home: &Path) -> Result<()> {
    if let Some(record) = read_record(home)?
        && record.phase != Phase::Completed
    {
        ensure_no_credential_transactions(home, &record)?;
    }
    Ok(())
}

fn ensure_no_credential_transactions(home: &Path, record: &Record) -> Result<()> {
    let root = home.join("startup-backups").join(&record.id);
    let mut bases = vec![
        (home.to_owned(), record.original.member_version),
        (
            root.join(&record.original.directory),
            record.original.member_version,
        ),
    ];
    if let Some(pass) = &record.interrupted {
        bases.push((root.join(&pass.directory), pass.member_version));
    }
    for (base, member_version) in bases {
        let layout_journal = base.join("storage-migration.toml");
        check_ancestors(home, &layout_journal)?;
        metadata(&layout_journal)?;
        if member_version < 4 {
            ensure!(
                !super::storage_layout::incomplete_operation(&layout_journal)?,
                "unfinished layout migration intersects startup recovery; materials preserved"
            );
        }
        let mut transaction_roots = [
            "v2/credential-transactions",
            "studio/v2/credential-transactions",
            "data/credential-transactions",
        ]
        .map(|relative| base.join(relative))
        .to_vec();
        let preserved = base.join("migration-backups");
        check_ancestors(home, &preserved)?;
        if metadata(&preserved)?.is_some_and(|meta| meta.is_dir()) {
            for entry in std::fs::read_dir(&preserved)? {
                let operation = entry?.path();
                if metadata(&operation)?.is_some_and(|meta| meta.is_dir()) {
                    for relative in ["v2", "studio/v2", "current-home/data"] {
                        transaction_roots
                            .push(operation.join(relative).join("credential-transactions"));
                    }
                }
            }
        }
        for path in transaction_roots {
            check_ancestors(home, &path)?;
            if let Some(meta) = metadata(&path)? {
                ensure!(
                    meta.is_dir(),
                    "invalid credential transaction root during startup recovery"
                );
                ensure!(
                    std::fs::read_dir(&path)?.next().transpose()?.is_none(),
                    "credential transaction intersects startup recovery; materials preserved"
                );
            }
        }
    }
    Ok(())
}

fn inventory(home: &Path, directory: String, member_version: u32) -> Result<ArchivePass> {
    let mut members = Vec::new();
    let mut directories = Vec::new();
    for member in member_names(member_version)? {
        let path = home.join(member);
        check_ancestors(home, &path)?;
        let meta = metadata(&path)?;
        directories.push(meta.as_ref().is_some_and(|meta| meta.is_dir()));
        members.push(if meta.is_some() {
            MoveState::Pending
        } else {
            MoveState::Absent
        });
    }
    Ok(ArchivePass {
        member_version,
        directory,
        members,
        directories,
    })
}

fn validate_pass(pass: &ArchivePass) -> Result<()> {
    ensure!(
        pass.members.len() == member_names(pass.member_version)?.len()
            && pass.directories.len() == member_names(pass.member_version)?.len(),
        "invalid backup member count"
    );
    ensure!(
        pass.directory == "original"
            || (pass.directory.starts_with("interrupted-") && valid_id(&pass.directory)),
        "invalid backup relative directory"
    );
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn metadata(path: &Path) -> Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink(),
                "startup recovery refuses symbolic links: {}",
                path.display()
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    meta.file_attributes() & 0x400 == 0,
                    "startup recovery refuses reparse points: {}",
                    path.display()
                );
            }
            Ok(Some(meta))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn move_member(home: &Path, root: &Path, pass: &mut ArchivePass, index: usize) -> Result<()> {
    if pass.members[index] == MoveState::Absent {
        return Ok(());
    }
    let source = home.join(member_names(pass.member_version)?[index]);
    let target = root
        .join(&pass.directory)
        .join(member_names(pass.member_version)?[index]);
    check_ancestors(home, &source)?;
    check_ancestors(home, &target)?;
    let source_exists = metadata(&source)?.is_some();
    let target_exists = metadata(&target)?.is_some();
    if pass.members[index] == MoveState::Moved {
        ensure!(
            !source_exists && target_exists,
            "backup member changed after move: {}",
            source.display()
        );
        return Ok(());
    }
    match (source_exists, target_exists) {
        (true, false) => {
            let parent = target.parent().context("backup member has no parent")?;
            std::fs::create_dir_all(parent)?;
            check_ancestors(home, &target)?;
            sync_ancestors(home, &target)?;
            pl_tool::workspace::move_owned_path(&source, &target)
                .with_context(|| format!("backup move failed: {}", source.display()))?;
        }
        (false, true) => {} // Rename completed before the journal update.
        _ => anyhow::bail!(
            "backup member is missing or conflicts: {}",
            source.display()
        ),
    }
    sync_ancestors(home, &source)?;
    sync_ancestors(home, &target)?;
    ensure!(
        metadata(&target)?.is_some_and(|meta| meta.is_dir() == pass.directories[index]),
        "backup member type changed"
    );
    pass.members[index] = MoveState::Moved;
    Ok(())
}

fn check_ancestors(home: &Path, path: &Path) -> Result<()> {
    let relative = path
        .strip_prefix(home)
        .context("backup path escaped data root")?;
    let mut directory = home.to_owned();
    ensure!(
        metadata(&directory)?.is_none_or(|meta| meta.is_dir()),
        "data root is not a directory"
    );
    let components = relative.components().collect::<Vec<_>>();
    for component in components.iter().take(components.len().saturating_sub(1)) {
        ensure!(
            matches!(component, std::path::Component::Normal(_)),
            "invalid backup path component"
        );
        directory.push(component);
        ensure!(
            metadata(&directory)?.is_none_or(|meta| meta.is_dir()),
            "backup ancestor is not a directory"
        );
    }
    Ok(())
}

fn sync_ancestors(home: &Path, path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let mut directory = path.parent().context("backup path has no parent")?;
        loop {
            std::fs::File::open(directory)?.sync_all()?;
            if directory == home {
                break;
            }
            directory = directory
                .parent()
                .context("backup parent escaped data root")?;
        }
    }
    #[cfg(not(unix))]
    let _ = (home, path);
    Ok(())
}

#[cfg(test)]
mod migration_fault_tests {
    use super::*;

    fn pending(home: &Path) -> Result<StartupBackup> {
        std::fs::create_dir_all(home.join("studio/v2"))?;
        std::fs::create_dir_all(home.join("v2/calls"))?;
        std::fs::write(home.join("config.toml"), b"original config")?;
        for suffix in ["", "-wal", "-shm"] {
            std::fs::write(
                home.join(format!("studio/v2/studio.sqlite{suffix}")),
                suffix.as_bytes(),
            )?;
        }
        std::fs::write(home.join("v2/calls/calls.sqlite"), b"calls bytes")?;
        let backup = StartupBackup {
            home: home.to_owned(),
            record: Record {
                version: 1,
                id: crate::studio::ids::new_id("recovery"),
                reason: "safe reason".into(),
                created_at: crate::studio::unix_seconds(),
                phase: Phase::Moving,
                original: inventory(home, "original".into(), 1)?,
                interrupted: None,
            },
        };
        std::fs::create_dir_all(backup.root())?;
        backup.persist()?;
        Ok(backup)
    }

    #[test]
    fn resumes_rename_before_journal_and_archives_interrupted_defaults() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut backup = pending(temp.path())?;
        let root = backup.root();
        move_member(temp.path(), &root, &mut backup.record.original, 0)?;
        // The on-disk journal still says Pending, as if the process exited just after rename.
        drop(backup);
        let resumed = StartupBackup::resume(temp.path())?.expect("resumed backup");
        assert_eq!(resumed.root(), root);
        for suffix in ["", "-wal", "-shm"] {
            assert_eq!(
                std::fs::read(root.join(format!("original/studio/v2/studio.sqlite{suffix}")))?,
                suffix.as_bytes()
            );
        }
        std::fs::write(temp.path().join("config.toml"), b"interrupted defaults")?;
        drop(resumed);
        let mut resumed = StartupBackup::resume(temp.path())?.expect("same recovery");
        let interrupted = std::fs::read_dir(&root)?
            .filter_map(|entry| entry.ok())
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("interrupted-")
            })
            .expect("interrupted attempt saved");
        assert_eq!(
            std::fs::read(interrupted.path().join("config.toml"))?,
            b"interrupted defaults"
        );
        assert_eq!(
            std::fs::read(root.join("original/config.toml"))?,
            b"original config"
        );
        resumed.complete()?;
        assert!(StartupBackup::resume(temp.path())?.is_none());
        assert_eq!(
            std::fs::read_dir(temp.path().join("startup-backups"))?.count(),
            1
        );
        Ok(())
    }

    #[test]
    fn conflicting_or_missing_backup_stops_without_overwriting() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let backup = pending(temp.path())?;
        let target = backup.root().join("original/config.toml");
        std::fs::create_dir_all(target.parent().expect("parent"))?;
        std::fs::write(&target, b"existing backup")?;
        assert!(StartupBackup::resume(temp.path()).is_err());
        assert_eq!(std::fs::read(&target)?, b"existing backup");
        assert_eq!(
            std::fs::read(temp.path().join("config.toml"))?,
            b"original config"
        );
        std::fs::remove_file(&target)?;
        let backup = StartupBackup::resume(temp.path())?.expect("resume after conflict fixed");
        std::fs::remove_file(backup.root().join("original/config.toml"))?;
        std::fs::write(temp.path().join("config.toml"), b"new attempt")?;
        assert!(StartupBackup::resume(temp.path()).is_err());
        assert_eq!(
            std::fs::read(temp.path().join("config.toml"))?,
            b"new attempt"
        );
        Ok(())
    }

    #[test]
    fn interrupted_backup_with_credential_material_stops_before_changes() -> Result<()> {
        for (relative, index) in [("v2", 2), ("studio/v2", 3)] {
            for already_moved in [false, true] {
                let temp = tempfile::tempdir()?;
                let mut backup = pending(temp.path())?;
                let transaction = temp
                    .path()
                    .join(relative)
                    .join("credential-transactions/pending");
                std::fs::create_dir_all(&transaction)?;
                std::fs::write(transaction.join("journal.json"), b"preserve")?;
                if already_moved {
                    let root = backup.root();
                    move_member(temp.path(), &root, &mut backup.record.original, index)?;
                }
                let journal = std::fs::read(temp.path().join(JOURNAL))?;
                let store = crate::config::ConfigStore::new(
                    crate::config::ConfigPaths::from_config_dir(temp.path()),
                    crate::config::test_config_environment(),
                );
                assert!(matches!(
                    store.load_for_startup(),
                    Err(crate::config::ConfigRuntimeError::Migration(_))
                ));
                assert!(StartupBackup::resume(temp.path()).is_err());
                assert_eq!(std::fs::read(temp.path().join(JOURNAL))?, journal);
                let base = if already_moved {
                    backup.root().join("original")
                } else {
                    temp.path().to_owned()
                };
                assert_eq!(
                    std::fs::read(
                        base.join(relative)
                            .join("credential-transactions/pending/journal.json")
                    )?,
                    b"preserve"
                );
                assert_eq!(
                    std::fs::read(temp.path().join("config.toml"))?,
                    b"original config"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn unfinished_layout_stops_backup_before_moving_its_journal() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let backup = pending(temp.path())?;
        let layout = b"schemaVersion = 1\noperationId = 'layout-interrupted'\nphase = 'building'\ncopied = []\nbotRoots = []\n[[roots]]\nsource = 'v2'\npresent = false\nmoved = false\n[[roots]]\nsource = 'studio/v2'\npresent = false\nmoved = false\n[[roots]]\nsource = 'skills'\npresent = false\nmoved = false\n";
        std::fs::write(temp.path().join("storage-migration.toml"), layout)?;
        assert!(super::super::storage_layout::incomplete_operation(
            &temp.path().join("storage-migration.toml")
        )?);
        let journal = std::fs::read(temp.path().join(JOURNAL))?;
        assert!(StartupBackup::resume(temp.path()).is_err());
        assert_eq!(std::fs::read(temp.path().join(JOURNAL))?, journal);
        assert_eq!(
            std::fs::read(temp.path().join("storage-migration.toml"))?,
            layout
        );
        assert_eq!(
            std::fs::read(temp.path().join("config.toml"))?,
            b"original config"
        );
        assert!(!backup.root().join("original/config.toml").exists());
        Ok(())
    }

    #[test]
    fn complete_layout_backup_resumes_moves_and_rejects_pending_credentials() -> Result<()> {
        for credential_root in [
            None,
            Some("v2"),
            Some("studio/v2"),
            Some("current-home/data"),
        ] {
            let temp = tempfile::tempdir()?;
            std::fs::write(temp.path().join("config.toml"), b"original config")?;
            std::fs::write(
                temp.path().join("storage-migration.toml"),
                b"unknown journal",
            )?;
            let operation = temp.path().join("migration-backups/layout-original");
            let original = operation.join("v2/source");
            std::fs::create_dir_all(original.parent().expect("fixture parent"))?;
            std::fs::write(&original, b"original history")?;
            if let Some(relative) = credential_root {
                std::fs::create_dir_all(
                    operation
                        .join(relative)
                        .join("credential-transactions/pending"),
                )?;
                assert!(StartupBackup::begin(temp.path(), "unsupported layout".into()).is_err());
                assert_eq!(std::fs::read(&original)?, b"original history");
                assert!(!temp.path().join(JOURNAL).exists());
                continue;
            }
            let mut backup = StartupBackup {
                home: temp.path().to_owned(),
                record: Record {
                    version: 2,
                    id: crate::studio::ids::new_id("recovery"),
                    reason: "unsupported layout".into(),
                    created_at: crate::studio::unix_seconds(),
                    phase: Phase::Moving,
                    original: inventory(temp.path(), "original".into(), 4)?,
                    interrupted: None,
                },
            };
            let root = backup.root();
            std::fs::create_dir_all(&root)?;
            backup.persist()?;
            // Simulate a rename that completed before its journal update.
            move_member(temp.path(), &root, &mut backup.record.original, 8)?;
            drop(backup);
            let mut resumed = StartupBackup::resume(temp.path())?.expect("same recovery");
            assert_eq!(resumed.root(), root);
            assert_eq!(
                std::fs::read(root.join("original/config.toml"))?,
                b"original config"
            );
            assert_eq!(
                std::fs::read(root.join("original/storage-migration.toml"))?,
                b"unknown journal"
            );
            assert_eq!(
                std::fs::read(root.join("original/migration-backups/layout-original/v2/source"))?,
                b"original history"
            );
            resumed.complete()?;
            assert!(StartupBackup::resume(temp.path())?.is_none());
        }
        Ok(())
    }

    #[test]
    fn completed_backup_record_does_not_block_current_credential_recovery() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut backup = pending(temp.path())?;
        backup.record.phase = Phase::Completed;
        backup.persist()?;
        let transaction = temp.path().join("data/credential-transactions/pending");
        std::fs::create_dir_all(&transaction)?;
        std::fs::write(transaction.join("journal.json"), b"preserve")?;
        assert!(StartupBackup::resume(temp.path())?.is_none());
        assert_eq!(
            std::fs::read(transaction.join("journal.json"))?,
            b"preserve"
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn occupied_source_preserves_journal_and_resumes_same_backup() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir()?;
        let backup = pending(temp.path())?;
        let root = backup.root();
        let occupied = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(temp.path().join("config.toml"))?;
        assert!(StartupBackup::resume(temp.path()).is_err());
        assert_eq!(
            std::fs::read_dir(temp.path().join("startup-backups"))?.count(),
            1
        );
        drop(occupied);
        let resumed = StartupBackup::resume(temp.path())?.expect("continued recovery");
        assert_eq!(resumed.root(), root);
        assert_eq!(
            std::fs::read(root.join("original/config.toml"))?,
            b"original config"
        );
        Ok(())
    }
}
