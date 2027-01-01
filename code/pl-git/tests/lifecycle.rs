//! Black-box coverage of branch facts, archive snapshots and controlled worktree moves.
use git2::Repository;
use pl_git::{
    Checkout, WORKTREE_SNAPSHOT_REF_PREFIX, capture_worktree_snapshot, create_branch_here,
    delete_snapshot_ref, list_branches, move_worktree, move_worktree_across_filesystems,
    registrations, resolve_ref_commit, restore_worktree_from_snapshot,
};
use std::{fs, path::Path};
use tempfile::{TempDir, tempdir};

fn setup() -> (TempDir, Checkout, Repository) {
    let dir = tempdir().unwrap();
    let checkout = Checkout::init(dir.path(), Some("main")).unwrap();
    let repo = Repository::open(dir.path()).unwrap();
    let mut config = repo.config().unwrap();
    config.set_str("user.name", "Test").unwrap();
    config.set_str("user.email", "test@example.org").unwrap();
    (dir, checkout, repo)
}

fn write(dir: &Path, name: &str, data: &str) {
    fs::write(dir.join(name), data).unwrap();
}

#[test]
fn branch_listing_reports_an_unborn_head_and_the_checked_out_branch() {
    let (dir, mut git, _repo) = setup();
    let unborn = list_branches(dir.path()).unwrap();
    assert_eq!(unborn.current_branch.as_deref(), Some("main"));
    assert_eq!(unborn.head_commit, None);
    assert!(unborn.branches.is_empty());
    assert!(resolve_ref_commit(dir.path(), None).is_err());

    let base = git.commit("base", true).unwrap();
    let listed = list_branches(dir.path()).unwrap();
    assert_eq!(listed.current_branch.as_deref(), Some("main"));
    assert_eq!(
        listed.head_commit.as_deref(),
        Some(base.to_string().as_str())
    );
    assert_eq!(listed.branches.len(), 1);
    assert_eq!(listed.branches[0].name, "main");
    assert!(listed.branches[0].is_head);

    let created = create_branch_here(dir.path(), "topic").unwrap();
    assert_eq!(created.name, "topic");
    assert_eq!(created.commit, base.to_string());
    assert!(created.is_head);
    let listed = list_branches(dir.path()).unwrap();
    assert_eq!(listed.current_branch.as_deref(), Some("topic"));
    let names: Vec<_> = listed
        .branches
        .iter()
        .map(|branch| (branch.name.as_str(), branch.is_head))
        .collect();
    assert_eq!(names, vec![("main", false), ("topic", true)]);
}

#[test]
fn baseline_resolution_accepts_every_standard_git_reference() {
    let (dir, mut git, _repo) = setup();
    write(dir.path(), "file", "one");
    git.add(&[".".into()]).unwrap();
    let base = git.commit("base", false).unwrap().to_string();
    write(dir.path(), "file", "two");
    git.add(&[".".into()]).unwrap();
    let head = git.commit("second", false).unwrap().to_string();

    assert_eq!(resolve_ref_commit(dir.path(), None).unwrap(), head);
    assert_eq!(resolve_ref_commit(dir.path(), Some("main")).unwrap(), head);
    assert_eq!(
        resolve_ref_commit(dir.path(), Some("refs/heads/main")).unwrap(),
        head
    );
    assert_eq!(resolve_ref_commit(dir.path(), Some(&base)).unwrap(), base);
    assert_eq!(
        resolve_ref_commit(dir.path(), Some(&base[..10])).unwrap(),
        base
    );
    for invalid in ["", "  main", "missing", "-x"] {
        assert!(
            resolve_ref_commit(dir.path(), Some(invalid)).is_err(),
            "{invalid:?} must not resolve"
        );
    }
}

#[test]
fn creating_a_branch_never_overwrites_or_touches_work_in_progress() {
    let (dir, mut git, repo) = setup();
    write(dir.path(), "committed", "one");
    git.add(&[".".into()]).unwrap();
    let base = git.commit("base", false).unwrap();
    write(dir.path(), "staged", "staged work");
    git.add(&["staged".into()]).unwrap();
    write(dir.path(), "unstaged", "unstaged work");

    create_branch_here(dir.path(), "feature").unwrap();
    assert!(create_branch_here(dir.path(), "feature").is_err());
    assert_eq!(
        repo.find_branch("feature", git2::BranchType::Local)
            .unwrap()
            .get()
            .target(),
        Some(base)
    );
    for invalid in ["", "-feature", "refs/heads/other", "HEAD", "bad name"] {
        assert!(
            create_branch_here(dir.path(), invalid).is_err(),
            "{invalid:?} must not be accepted"
        );
    }
    assert_eq!(repo.head().unwrap().shorthand().unwrap(), "feature");
    assert_eq!(
        fs::read_to_string(dir.path().join("unstaged")).unwrap(),
        "unstaged work"
    );
    let index = Repository::open(dir.path()).unwrap().index().unwrap();
    assert!(index.get_path(Path::new("staged"), 0).is_some());
    assert!(index.get_path(Path::new("unstaged"), 0).is_none());
}

#[test]
fn snapshot_round_trip_preserves_staged_unstaged_deleted_and_untracked_work() {
    let (dir, mut git, repo) = setup();
    write(dir.path(), ".gitignore", "ignored\n");
    write(dir.path(), "staged", "base");
    write(dir.path(), "unstaged", "base");
    write(dir.path(), "deleted", "base");
    write(dir.path(), "untouched", "base");
    git.add(&[".".into()]).unwrap();
    let base = git.commit("base", false).unwrap();

    let pool = tempdir().unwrap();
    let worktree = pool.path().join("session");
    fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    git.create_detached("session", &worktree, base).unwrap();
    let snapshot_ref = format!("{WORKTREE_SNAPSHOT_REF_PREFIX}thread-1");

    // staged, unstaged, deleted, untracked and ignored content in the linked checkout.
    write(&worktree, "staged", "staged work");
    Checkout::open(&worktree)
        .unwrap()
        .add(&["staged".into()])
        .unwrap();
    write(&worktree, "unstaged", "unstaged work");
    fs::remove_file(worktree.join("deleted")).unwrap();
    write(&worktree, "untracked", "new file");
    write(&worktree, "ignored", "runtime state");

    let captured = capture_worktree_snapshot(&worktree, &snapshot_ref).unwrap();
    assert_eq!(captured.ref_name, snapshot_ref);
    assert_eq!(captured.head_commit, base.to_string());
    assert_eq!(captured.branch_name, None);
    assert!(captured.has_uncommitted_changes);

    // The linked checkout keeps its own index, `HEAD` and every file.
    let linked = Checkout::open(&worktree).unwrap();
    let status = linked.inspect().unwrap();
    assert_eq!(status.head, base.to_string());
    assert!(status.changed_files.contains(&"staged".to_string()));
    assert_eq!(
        fs::read_to_string(worktree.join("staged")).unwrap(),
        "staged work"
    );
    let linked_index = Repository::open(&worktree).unwrap().index().unwrap();
    assert!(linked_index.get_path(Path::new("staged"), 0).is_some());
    assert_eq!(linked_index.len(), 5);

    // The main repository is untouched: no staged work, no new files, no moved `HEAD`.
    let main = Checkout::open(dir.path()).unwrap();
    let main_status = main.inspect().unwrap();
    assert!(main_status.changed_files.is_empty(), "{main_status:?}");
    assert_eq!(main_status.head, base.to_string());
    let main_index = repo.index().unwrap();
    assert_eq!(main_index.len(), 5);
    assert!(main_index.get_path(Path::new("unstaged"), 0).is_some());
    assert!(
        repo.find_blob(main_index.get_path(Path::new("unstaged"), 0).unwrap().id)
            .unwrap()
            .content()
            == b"base"
    );
    assert!(!dir.path().join("untracked").exists());

    // Restoring rebuilds the checkout content while `HEAD` and the index stay on the baseline.
    let restored_path = pool.path().join("restored");
    let restored =
        restore_worktree_from_snapshot(dir.path(), &restored_path, &snapshot_ref, Some("main"))
            .unwrap();
    assert_eq!(restored.head_commit, base.to_string());
    assert_eq!(restored.snapshot_commit, captured.snapshot_commit);
    assert_eq!(restored.branch_name, None, "main is checked out elsewhere");
    assert!(restored.restored_uncommitted_changes);
    assert_eq!(
        fs::read_to_string(restored_path.join("staged")).unwrap(),
        "staged work"
    );
    assert_eq!(
        fs::read_to_string(restored_path.join("unstaged")).unwrap(),
        "unstaged work"
    );
    assert_eq!(
        fs::read_to_string(restored_path.join("untracked")).unwrap(),
        "new file"
    );
    assert_eq!(
        fs::read_to_string(restored_path.join("untouched")).unwrap(),
        "base"
    );
    assert!(!restored_path.join("deleted").exists());
    assert!(!restored_path.join("ignored").exists());
    let restored_checkout = Checkout::open(&restored_path).unwrap();
    let restored_status = restored_checkout.inspect().unwrap();
    assert_eq!(restored_status.head, base.to_string());
    assert_eq!(restored_status.branch, None);
    let mut changed = restored_status.changed_files.clone();
    changed.sort();
    assert_eq!(
        changed,
        vec![
            "deleted".to_string(),
            "staged".to_string(),
            "unstaged".to_string(),
            "untracked".to_string()
        ],
        "{restored_status:?}"
    );
    assert_eq!(
        Repository::open(&restored_path)
            .unwrap()
            .index()
            .unwrap()
            .len(),
        5
    );

    // A branch that nothing else checks out is adopted instead of keeping a detached `HEAD`.
    let topic = repo.find_commit(base).unwrap();
    repo.branch("topic", &topic, false).unwrap();
    let second_path = pool.path().join("restored-branch");
    let second =
        restore_worktree_from_snapshot(dir.path(), &second_path, &snapshot_ref, Some("topic"))
            .unwrap();
    assert_eq!(second.branch_name.as_deref(), Some("topic"));
    let second_status = Checkout::open(&second_path).unwrap().inspect().unwrap();
    assert_eq!(second_status.branch.as_deref(), Some("topic"));
    assert_eq!(second_status.head, base.to_string());
    assert_eq!(
        fs::read_to_string(second_path.join("untracked")).unwrap(),
        "new file"
    );

    assert!(delete_snapshot_ref(dir.path(), &snapshot_ref).unwrap());
    assert!(!delete_snapshot_ref(dir.path(), &snapshot_ref).unwrap());
    assert!(repo.find_reference(&snapshot_ref).is_err());
    assert!(
        restore_worktree_from_snapshot(
            dir.path(),
            &pool.path().join("after-delete"),
            &snapshot_ref,
            None
        )
        .is_err()
    );
}

#[test]
fn snapshots_refuse_references_outside_their_namespace() {
    let (dir, mut git, repo) = setup();
    let base = git.commit("base", true).unwrap();
    repo.branch("keep", &repo.find_commit(base).unwrap(), false)
        .unwrap();
    for reference in [
        "refs/heads/keep",
        "refs/anywork/snapshots/",
        "refs/anywork/snapshots/../heads/keep",
        "refs/anywork/snapshots/leaf/",
        "HEAD",
    ] {
        assert!(
            delete_snapshot_ref(dir.path(), reference).is_err(),
            "{reference:?} must be refused"
        );
    }
    let snapshot = format!("{WORKTREE_SNAPSHOT_REF_PREFIX}thread-2");
    capture_worktree_snapshot(dir.path(), &snapshot).unwrap();
    assert!(repo.find_reference("refs/heads/keep").is_ok());
}

#[test]
fn moving_a_worktree_updates_both_links_and_its_registration() {
    let (dir, mut git, _repo) = setup();
    let base = git.commit("base", true).unwrap();
    let pool = tempdir().unwrap();
    let old = pool.path().join("old").join("session");
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    git.create_detached("session", &old, base).unwrap();
    write(&old, "worktree-file", "kept");

    let moved = move_worktree(dir.path(), &old, &pool.path().join("new").join("session")).unwrap();
    let new = pool.path().join("new").join("session");
    assert!(!moved.copied);
    assert_eq!(moved.name, "session");
    assert_eq!(moved.head_commit, base.to_string());
    assert!(!old.exists());
    assert_eq!(
        fs::read_to_string(new.join("worktree-file")).unwrap(),
        "kept"
    );
    assert_eq!(
        registrations(dir.path()).unwrap().unwrap().1,
        vec![new.clone()]
    );
    let registered = Checkout::open(dir.path()).unwrap().list().unwrap();
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0].path, new.to_str().unwrap());
    let linked = Repository::open(&new).unwrap();
    assert!(linked.head_detached().unwrap());
    assert_eq!(linked.head().unwrap().target(), Some(base));
    assert_eq!(
        Checkout::open(dir.path())
            .unwrap()
            .removal_registration(&new, true, Some(&base.to_string()))
            .unwrap(),
        "session"
    );
}

#[test]
fn cross_filesystem_moves_copy_then_cut_over_and_keep_the_old_checkout_on_failure() {
    let (dir, mut git, _repo) = setup();
    let base = git.commit("base", true).unwrap();
    let pool = tempdir().unwrap();
    let old = pool.path().join("old").join("session");
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    git.create_detached("session", &old, base).unwrap();
    write(&old, "worktree-file", "kept");

    let moved = move_worktree_across_filesystems(
        dir.path(),
        &old,
        &pool.path().join("copy").join("session"),
    )
    .unwrap();
    let new = pool.path().join("copy").join("session");
    assert!(moved.copied);
    assert!(!old.exists());
    assert_eq!(
        fs::read_to_string(new.join("worktree-file")).unwrap(),
        "kept"
    );
    assert_eq!(
        registrations(dir.path()).unwrap().unwrap().1,
        vec![new.clone()]
    );
    let linked = Repository::open(&new).unwrap();
    assert_eq!(linked.head().unwrap().target(), Some(base));
    assert!(linked.head_detached().unwrap());

    // An occupied target is refused before anything moves, so the old checkout keeps working.
    let occupied = pool.path().join("occupied");
    fs::create_dir_all(&occupied).unwrap();
    write(&occupied, "existing", "mine");
    assert!(move_worktree(dir.path(), &new, &occupied).is_err());
    assert!(new.exists());
    assert_eq!(
        registrations(dir.path()).unwrap().unwrap().1,
        vec![new.clone()]
    );
    assert_eq!(
        Repository::open(&new).unwrap().head().unwrap().target(),
        Some(base)
    );
    assert_eq!(
        fs::read_to_string(occupied.join("existing")).unwrap(),
        "mine"
    );
}

#[test]
fn managed_worktree_lifecycle_ignores_hooks_filters_and_force_removes_submodules_and_unborn_head() {
    let (dir, git, repo) = setup();
    write(
        dir.path(),
        ".gitattributes",
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    );
    write(dir.path(), "asset.bin", "binary-payload");
    write(dir.path(), "tracked.txt", "base\n");
    write(
        dir.path(),
        ".gitmodules",
        "[submodule \"sub\"]\n\tpath = sub\n\turl = https://example.invalid/sub.git\n",
    );
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree_id = index.write_tree().unwrap();
    let tree = repo.find_tree(tree_id).unwrap();
    let sig = repo.signature().unwrap();
    let base = repo
        .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
        .unwrap();

    // Install a post-checkout hook; managed worktree creation and archive snapshots must not fail.
    let hooks_dir = dir.path().join(".git/hooks");
    fs::create_dir_all(&hooks_dir).unwrap();
    write(&hooks_dir, "post-checkout", "#!/bin/sh\nexit 0\n");

    let pool = tempdir().unwrap();
    let worktree = pool.path().join("session");
    fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    git.create_detached("session", &worktree, base).unwrap();
    let main = Checkout::open(dir.path()).unwrap();
    assert_eq!(
        main.removal_registration(&worktree, false, Some(&base.to_string()))
            .unwrap(),
        "session"
    );

    write(&worktree, "tracked.txt", "edited\n");
    write(&worktree, "untracked.txt", "new\n");
    let snapshot_ref = format!("{WORKTREE_SNAPSHOT_REF_PREFIX}hooks-lfs");
    let captured = capture_worktree_snapshot(&worktree, &snapshot_ref).unwrap();
    assert!(captured.has_uncommitted_changes);

    let restored_path = pool.path().join("restored");
    restore_worktree_from_snapshot(dir.path(), &restored_path, &snapshot_ref, None).unwrap();
    assert_eq!(
        fs::read_to_string(restored_path.join("tracked.txt")).unwrap(),
        "edited\n"
    );
    assert_eq!(
        fs::read_to_string(restored_path.join("untracked.txt")).unwrap(),
        "new\n"
    );

    // Ordinary removal protects edits, not the committed .gitmodules declaration.
    assert!(matches!(
        main.removal_registration(&worktree, false, Some(&base.to_string())),
        Err(pl_git::Error::Invalid("dirty worktree"))
    ));
    assert_eq!(
        main.removal_registration(&worktree, true, Some(&base.to_string()))
            .unwrap(),
        "session"
    );

    // Switch the linked worktree to an unborn HEAD; forced removal with no expected_head accepts it.
    let linked_repo = Repository::open(&worktree).unwrap();
    linked_repo.set_head("refs/heads/orphan-branch").unwrap();
    assert!(
        Checkout::open(&worktree)
            .unwrap()
            .head_id()
            .unwrap()
            .is_none()
    );
    assert_eq!(
        main.removal_registration(&worktree, true, None).unwrap(),
        "session"
    );
}
