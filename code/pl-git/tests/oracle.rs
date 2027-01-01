//! Native Git is a development oracle only. The workflow tests run with an empty PATH.
use pl_git::{Checkout, MergeMode, MergeOutcome};
use std::{fs, path::Path, process::Command};

fn git(dir: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().into()
}

#[test]
fn native_git_can_repair_relative_links_and_read_embedded_registration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut repo = Checkout::init(path, Some("main")).unwrap();
    git(path, &["config", "user.name", "Test"]);
    git(path, &["config", "user.email", "test@example.org"]);
    let base = repo.commit("first", true).unwrap();
    let target = path.join("linked");
    repo.create_detached("linked", &target, base).unwrap();
    git(
        path,
        &[
            "worktree",
            "repair",
            "--relative-paths",
            target.to_str().unwrap(),
        ],
    );
    let repo = Checkout::open(path).unwrap();
    assert_eq!(repo.list().unwrap()[0].path, target.to_str().unwrap());
    assert_eq!(
        repo.removal_registration(&target, false, Some(&base.to_string()))
            .unwrap(),
        "linked"
    );
}

#[test]
fn ordinary_removal_accepts_an_uninitialized_gitlink_like_git() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut repo = Checkout::init(root, Some("main")).unwrap();
    git(root, &["config", "user.name", "Test"]);
    git(root, &["config", "user.email", "test@example.org"]);
    let base = repo.commit("base", true).unwrap();
    fs::write(
        root.join(".gitmodules"),
        "[submodule \"lib\"]\n\tpath = deps/lib\n\turl = ./lib\n",
    )
    .unwrap();
    git(root, &["add", ".gitmodules"]);
    git(
        root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{base},deps/lib"),
        ],
    );
    git(root, &["commit", "-qm", "declare submodule"]);
    let child = root.join("child");
    repo.create_detached("child", &child, repo.head_id().unwrap().unwrap())
        .unwrap();
    assert!(git(&child, &["ls-files", "--stage", "deps/lib"]).starts_with("160000 "));
    assert!(git(&child, &["status", "--porcelain"]).is_empty());
    assert!(!child.join("deps/lib/.git").exists());

    let registration = repo.removal_registration(&child, false, None);
    git(root, &["worktree", "remove", child.to_str().unwrap()]);
    assert_eq!(registration.unwrap(), "child");
}

#[test]
fn abort_after_conflict_matches_native_index_files_and_state() {
    let run = |native: bool| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut repo = Checkout::init(path, Some("main")).unwrap();
        git(path, &["config", "user.name", "Test"]);
        git(path, &["config", "user.email", "test@example.org"]);
        for (branch, content) in [("main", "base"), ("topic", "theirs"), ("main", "ours")] {
            if content == "theirs" {
                git(path, &["switch", "-c", branch]);
            }
            if content == "ours" {
                git(path, &["switch", branch]);
            }
            fs::write(path.join("file"), content).unwrap();
            fs::write(path.join("other"), "keep").unwrap();
            repo.add(&[".".into()]).unwrap();
            repo.commit(content, false).unwrap();
        }
        assert_eq!(
            repo.merge("topic", MergeMode::Default, false, None)
                .unwrap(),
            MergeOutcome::Conflicted
        );
        fs::write(path.join("other"), "edited").unwrap();
        fs::write(path.join("new"), "untracked").unwrap();
        if native {
            git(path, &["merge", "--abort"]);
        } else {
            repo.abort_merge().unwrap();
        }
        (
            git(path, &["ls-files", "--stage"]),
            git(path, &["status", "--porcelain"]),
            ["file", "other", "new"].map(|name| fs::read(path.join(name)).unwrap()),
            path.join(".git/MERGE_HEAD").exists(),
        )
    };
    assert_eq!(run(false), run(true));
}
