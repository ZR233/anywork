use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::{BufRead, BufReader, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Source {
    Commit {
        commit: String,
    },
    Worktree {
        head: String,
        content_sha256: String,
        deleted_tracked_paths: Vec<String>,
        untracked_paths: Vec<String>,
    },
}

pub(super) struct Snapshot {
    pub source: Source,
    pub files: BTreeMap<String, Vec<u8>>,
}

pub(super) fn read(rev: Option<&str>, worktree: bool) -> Result<Snapshot> {
    let root = PathBuf::from(text_line(&git(
        Path::new("."),
        &["rev-parse", "--show-toplevel"],
    )?)?);
    let spec = format!("{}^{{commit}}", rev.unwrap_or("HEAD"));
    let commit = text_line(&git(
        &root,
        &["rev-parse", "--verify", "--end-of-options", &spec],
    )?)?;
    if worktree {
        read_worktree(&root, commit)
    } else {
        read_commit(&root, commit)
    }
}

fn text_line(bytes: &[u8]) -> Result<String> {
    Ok(std::str::from_utf8(bytes)?
        .trim_end_matches(['\r', '\n'])
        .to_owned())
}

fn git_command(root: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    command
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = git_command(root).args(args).output().context("run Git")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim_end()
    );
    Ok(output.stdout)
}

fn records(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split(|b| *b == 0).filter(|record| !record.is_empty())
}

fn safe_repo_path(path: &str) -> Result<&str> {
    ensure!(
        !path.is_empty()
            && !path.contains(['\\', ':'])
            && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
            && Path::new(path)
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "unsupported repository path {path:?}"
    );
    Ok(path)
}

fn read_commit(root: &Path, commit: String) -> Result<Snapshot> {
    let tree = git(root, &["ls-tree", "-rz", "--full-tree", &commit])?;
    let mut entries = Vec::new();
    let mut input = tempfile::tempfile().context("open temporary Git batch input")?;
    for record in records(&tree) {
        let (header, path) = std::str::from_utf8(record)?
            .split_once('\t')
            .context("invalid git ls-tree record")?;
        let (mode, oid) = header
            .split_once(" blob ")
            .with_context(|| format!("unsupported non-blob tree entry {path:?}: {header}"))?;
        ensure!(
            matches!(mode, "100644" | "100755"),
            "unsupported non-regular Git entry {path:?}: {mode}"
        );
        let path = safe_repo_path(path)?;
        writeln!(input, "{oid}")?;
        entries.push((path, oid));
    }
    input.rewind()?;
    let mut child = git_command(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::from(input))
        .stdout(Stdio::piped())
        .spawn()
        .context("run git cat-file --batch")?;
    let mut reader = BufReader::new(child.stdout.take().context("missing Git stdout pipe")?);
    let result = read_blobs(&mut reader, entries);
    // If the protocol failed, close stdout before joining the writer.
    drop(reader);
    let status = child.wait().context("wait for git cat-file --batch")?;
    let files = result?;
    ensure!(
        status.success(),
        "git cat-file --batch exited with {status}"
    );
    Ok(Snapshot {
        source: Source::Commit { commit },
        files,
    })
}

fn read_blobs(
    reader: &mut impl BufRead,
    entries: Vec<(&str, &str)>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut header = String::new();
    for (path, oid) in entries {
        header.clear();
        reader.read_line(&mut header)?;
        let size = header
            .strip_prefix(oid)
            .and_then(|rest| rest.strip_prefix(" blob "))
            .and_then(|size| size.strip_suffix('\n'))
            .with_context(|| format!("missing or invalid Git blob for {path:?}: {header:?}"))?
            .parse::<u64>()?;
        let mut bytes = Vec::new();
        let read = reader.take(size).read_to_end(&mut bytes)?;
        ensure!(read as u64 == size, "truncated Git blob for {path:?}");
        let mut delimiter = [0];
        reader.read_exact(&mut delimiter)?;
        ensure!(
            delimiter[0] == b'\n',
            "invalid Git blob delimiter after {path:?}"
        );
        files.insert(path.to_owned(), bytes);
    }
    Ok(files)
}

fn read_worktree(root: &Path, head: String) -> Result<Snapshot> {
    let tracked = git(root, &["ls-files", "-z", "--cached", "--deduplicate"])?;
    let untracked = git(root, &["ls-files", "-z", "--others", "--exclude-standard"])?;
    let mut files = BTreeMap::new();
    let mut untracked_paths = BTreeSet::new();
    let mut deleted_tracked_paths = BTreeSet::new();
    for (listing, tracked) in [(&tracked, true), (&untracked, false)] {
        for record in records(listing) {
            let path = safe_repo_path(std::str::from_utf8(record)?)?;
            // Never read through a symlink in the checkout (including ancestor directories).
            let mut entry = root.to_path_buf();
            let mut missing = false;
            for part in path.split('/') {
                entry.push(part);
                match fs::symlink_metadata(&entry) {
                    Ok(meta) => ensure!(
                        !meta.is_symlink(),
                        "unsupported worktree symlink at {path:?}"
                    ),
                    Err(error) if tracked && error.kind() == std::io::ErrorKind::NotFound => {
                        deleted_tracked_paths.insert(path.to_owned());
                        missing = true;
                        break;
                    }
                    Err(error) => return Err(error).with_context(|| format!("inspect {path:?}")),
                }
            }
            if missing {
                continue;
            }
            ensure!(
                entry.is_file(),
                "unsupported non-regular worktree entry {path:?}"
            );
            let bytes = fs::read(&entry).with_context(|| format!("read worktree file {path:?}"))?;
            files.insert(path.to_owned(), bytes);
            if !tracked {
                untracked_paths.insert(path.to_owned());
            }
        }
    }
    let head_files = git(
        root,
        &["ls-tree", "-rz", "--full-tree", "--name-only", &head],
    )?;
    for record in records(&head_files) {
        let path = safe_repo_path(std::str::from_utf8(record)?)?;
        if !files.contains_key(path) {
            deleted_tracked_paths.insert(path.to_owned());
        }
    }
    let mut digest = Sha256::new();
    for (path, bytes) in &files {
        digest.update((path.len() as u64).to_le_bytes());
        digest.update(path.as_bytes());
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    Ok(Snapshot {
        source: Source::Worktree {
            head,
            content_sha256: hex::encode(digest.finalize()),
            deleted_tracked_paths: deleted_tracked_paths.into_iter().collect(),
            untracked_paths: untracked_paths.into_iter().collect(),
        },
        files,
    })
}

#[derive(Deserialize)]
pub(super) struct Metadata {
    pub packages: Vec<Package>,
    pub workspace_members: BTreeSet<String>,
}

#[derive(Deserialize)]
pub(super) struct Package {
    pub id: String,
    pub name: String,
    pub manifest_path: PathBuf,
    pub features: BTreeMap<String, Vec<String>>,
    pub targets: Vec<Target>,
}

#[derive(Deserialize)]
pub(super) struct Target {
    pub name: String,
    pub kind: Vec<String>,
    pub src_path: PathBuf,
    #[serde(default, rename = "required-features")]
    pub required_features: Vec<String>,
}

pub(super) fn metadata(snapshot: &Snapshot) -> Result<(tempfile::TempDir, Metadata)> {
    // `--no-deps` still discovers automatic targets via the filesystem. Give Cargo exactly
    // the captured snapshot, never the caller's checkout, and keep all input reads offline.
    let temp = tempfile::Builder::new()
        .prefix("runtime-source-baseline-")
        .tempdir()
        .context("create temporary snapshot for Cargo metadata")?;
    let root = temp.path();
    for (path, bytes) in &snapshot.files {
        let file = root.join(path);
        fs::create_dir_all(file.parent().context("missing snapshot parent")?)?;
        fs::write(&file, bytes).with_context(|| format!("materialize {path:?}"))?;
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(root)
        .args([
            "metadata",
            "--offline",
            "--locked",
            "--no-deps",
            "--format-version",
            "1",
        ])
        .output()
        .context("run cargo metadata for the captured snapshot")?;
    if !output.status.success() {
        bail!(
            "Cargo could not identify the snapshot workspace: {}",
            String::from_utf8_lossy(&output.stderr).trim_end()
        );
    }
    Ok((
        temp,
        serde_json::from_slice(&output.stdout).context("decode Cargo metadata")?,
    ))
}

pub(super) fn relative(root: &Path, absolute: &Path) -> Result<String> {
    let root = root.canonicalize()?;
    // `canonicalize` uses the platform's absolute path spelling. On Windows the std API
    // can return a verbatim prefix while Cargo reports a conventional prefix.
    let absolute = absolute.canonicalize()?;
    let relative = absolute
        .strip_prefix(root)
        .context("Cargo target or manifest outside the snapshot")?;
    let mut parts = Vec::new();
    for part in relative.components() {
        let Component::Normal(part) = part else {
            bail!("invalid snapshot path: {relative:?}")
        };
        parts.push(part.to_str().context("non-UTF-8 snapshot path")?);
    }
    let path = parts.join("/");
    Ok(safe_repo_path(&path)?.to_owned())
}

pub(super) fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

pub(super) fn in_dir(path: &str, dir: &str) -> bool {
    dir.is_empty()
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub(super) fn join(dir: &str, path: &str) -> Option<String> {
    let mut parts: Vec<_> = dir.split('/').filter(|part| !part.is_empty()).collect();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => parts.push(OsStr::to_str(part)?),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            _ => return None,
        }
    }
    Some(parts.join("/"))
}
