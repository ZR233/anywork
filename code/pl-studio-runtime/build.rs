use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// Both bundled trees form one builtin resource bundle; the fingerprint must cover every file of
/// both trees so a change in either one republishes the whole product-owned directory.
const BUNDLED_TREES: [&str; 2] = ["assets/instructions", "assets/skills"];

fn files(root: &Path, directory: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("read bundled builtin resource directory") {
        let entry = entry.expect("read bundled builtin resource entry");
        let path = entry.path();
        // Directories and files are both tracked: a new or removed subdirectory must rebuild.
        println!("cargo:rerun-if-changed={}", path.display());
        if entry
            .file_type()
            .expect("read bundled builtin resource type")
            .is_dir()
        {
            files(root, &path, out);
        } else {
            out.push(
                path.strip_prefix(root)
                    .expect("relative bundled builtin resource path")
                    .into(),
            );
        }
    }
}
fn main() {
    let mut digest = Sha256::new();
    for tree in BUNDLED_TREES {
        let root = Path::new(tree);
        println!("cargo:rerun-if-changed={tree}");
        let tree_name = root
            .file_name()
            .expect("bundled tree name")
            .to_str()
            .expect("UTF-8 bundled tree name");
        let mut paths = Vec::new();
        files(root, root, &mut paths);
        paths.sort();
        for path in paths {
            let relative = path
                .to_str()
                .expect("UTF-8 bundled builtin resource path")
                .replace('\\', "/");
            // The tree name keeps identical relative paths in both trees unambiguous.
            let name = format!("{tree_name}/{relative}");
            let contents = fs::read(root.join(&path)).expect("read bundled builtin resource file");
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name.as_bytes());
            digest.update((contents.len() as u64).to_le_bytes());
            digest.update(&contents);
        }
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(
        output.join("builtin_resources_fingerprint"),
        hex::encode(digest.finalize()),
    )
    .expect("write builtin resources fingerprint");
    if let Ok(target) = env::var("TARGET") {
        println!("cargo:rustc-env=PL_BUILD_TARGET={target}");
    }
    emit_git_commit_env();
}

fn emit_git_commit_env() {
    println!("cargo:rerun-if-env-changed=PL_GIT_COMMIT");
    if let Ok(commit) = env::var("PL_GIT_COMMIT") {
        assert!(
            commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "PL_GIT_COMMIT must be a full Git commit"
        );
        println!("cargo:rustc-env=PL_GIT_COMMIT={commit}");
        return;
    }
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    if let Some(git_dir) = find_git_dir(&manifest_dir) {
        let head = git_dir.join("HEAD");
        if head.exists() {
            println!("cargo:rerun-if-changed={}", head.display());
            if let Ok(head_content) = fs::read_to_string(&head)
                && let Some(ref_path) = head_content.trim().strip_prefix("ref: ")
            {
                let target_ref = git_dir.join(ref_path.trim());
                let common = fs::read_to_string(git_dir.join("commondir"))
                    .map(|path| git_dir.join(path.trim()))
                    .unwrap_or_else(|_| git_dir.clone());
                let target_ref = if target_ref.exists() {
                    target_ref
                } else {
                    common.join(ref_path.trim())
                };
                println!("cargo:rerun-if-changed={}", target_ref.display());
                println!(
                    "cargo:rerun-if-changed={}",
                    common.join("packed-refs").display()
                );
            }
        }
    }
    let Ok(output) = std::process::Command::new("git")
        .arg("-C")
        .arg(&manifest_dir)
        .args(["rev-parse", "HEAD"])
        .output()
    else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if commit.len() == 40 && commit.chars().all(|ch| ch.is_ascii_hexdigit()) {
        println!("cargo:rustc-env=PL_GIT_COMMIT={commit}");
    }
}

fn find_git_dir(start: &Path) -> Option<PathBuf> {
    for ancestor in start.ancestors() {
        let candidate = ancestor.join(".git");
        if candidate.is_dir() {
            return Some(candidate);
        }
        if candidate.is_file()
            && let Ok(text) = fs::read_to_string(&candidate)
            && let Some(rest) = text.trim().strip_prefix("gitdir: ")
        {
            let path = Path::new(rest.trim());
            return Some(if path.is_absolute() {
                path.to_path_buf()
            } else {
                ancestor.join(path)
            });
        }
    }
    None
}
