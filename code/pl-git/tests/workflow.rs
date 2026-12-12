use git2::{Repository, RepositoryState};
use pl_git::{Checkout, MergeMode, MergeOutcome, registrations};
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
fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap()
}

#[test]
fn unborn_reset_then_commit_index_only() {
    let (dir, mut git, repo) = setup();
    let path = dir.path();
    write(path, "a", "one");
    write(path, "b", "two");
    git.add(&[".".into()]).unwrap();
    git.reset(&["b".into()]).unwrap();
    assert_eq!(git.head_id().unwrap(), None);
    assert_eq!(read(path, "b"), "two");
    write(path, "a", "three");
    Checkout::init(path, Some("other")).unwrap();
    let id = git.commit("first", false).unwrap();
    assert_eq!(repo.head().unwrap().shorthand().unwrap(), "main");
    let first = repo.find_commit(id).unwrap();
    assert_eq!(first.parent_count(), 0);
    let tree = first.tree().unwrap();
    assert_eq!(tree.len(), 1);
    assert_eq!(
        repo.find_blob(tree.get_name("a").unwrap().id())
            .unwrap()
            .content(),
        b"one"
    );
    assert_eq!(read(path, "a"), "three");
    assert!(git.commit("empty", false).is_err());
    git.commit("empty", true).unwrap();
    fs::remove_file(path.join("a")).unwrap();
    git.add(&["a".into()]).unwrap();
    assert!(repo.index().unwrap().is_empty());
}

#[test]
fn detached_checkout_and_precise_prune() {
    let (dir, mut git, repo) = setup();
    assert!(git.commit("first", false).is_err());
    let base = git.commit("base", true).unwrap();
    let pool = tempdir().unwrap();
    let child = pool.path().join("child");
    git.create_detached("child", &child, base).unwrap();
    let linked = Repository::open(&child).unwrap();
    assert!(linked.head_detached().unwrap());
    assert_eq!(linked.head().unwrap().target(), Some(base));
    assert!(
        repo.find_reference("refs/heads/anywork-bootstrap/child")
            .is_err()
    );
    drop(linked);
    assert!(git.prune_missing("child", &child).is_err());
    fs::remove_dir_all(&child).unwrap();
    assert_eq!(
        registrations(dir.path()).unwrap().unwrap().1,
        vec![child.clone()]
    );
    git.prune_missing("child", &child).unwrap();
    assert!(repo.worktrees().unwrap().is_empty());
}

fn diverge(dir: &Path, git: &mut Checkout, repo: &Repository, theirs: &str) {
    write(dir, "file", "base");
    write(dir, "other", "unchanged");
    git.add(&[".".into()]).unwrap();
    let base = git.commit("base", false).unwrap();
    repo.branch("topic", &repo.find_commit(base).unwrap(), false)
        .unwrap();
    repo.set_head("refs/heads/topic").unwrap();
    write(dir, "file", theirs);
    git.add(&["file".into()]).unwrap();
    git.commit("topic", false).unwrap();
    repo.set_head("refs/heads/main").unwrap();
    repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
        .unwrap();
    write(dir, "file", "ours");
    git.add(&["file".into()]).unwrap();
    git.commit("ours", false).unwrap();
}

#[test]
fn conflict_abort_preserves_other_edits_then_continue() {
    let (dir, mut git, repo) = setup();
    let path = dir.path();
    diverge(path, &mut git, &repo, "theirs");
    let ours = git.head_id().unwrap();
    for abort in [true, false] {
        assert_eq!(
            git.merge("topic", MergeMode::Default, false, None).unwrap(),
            MergeOutcome::Conflicted
        );
        assert!(
            Repository::open(path)
                .unwrap()
                .index()
                .unwrap()
                .has_conflicts()
        );
        if abort {
            write(path, "other", "keep");
            write(path, "new", "untracked");
            git.abort_merge().unwrap();
            assert_eq!(read(path, "file"), "ours");
            assert_eq!(read(path, "other"), "keep");
            assert_eq!(read(path, "new"), "untracked");
            assert_eq!(git.head_id().unwrap(), ours);
            write(path, "other", "unchanged");
        } else {
            write(path, "file", "resolved");
            git.add(&["file".into()]).unwrap();
            let id = git.continue_merge().unwrap();
            assert_eq!(repo.find_commit(id).unwrap().parent_count(), 2);
        }
        assert_eq!(repo.state(), RepositoryState::Clean);
    }
}

#[test]
fn same_tree_merge_records_both_parents() {
    let (dir, mut git, repo) = setup();
    diverge(dir.path(), &mut git, &repo, "ours");
    assert!(
        git.merge("topic", MergeMode::FastForwardOnly, false, None)
            .is_err()
    );
    let MergeOutcome::Committed(id) = git.merge("topic", MergeMode::Default, false, None).unwrap()
    else {
        panic!()
    };
    let commit = repo.find_commit(id).unwrap();
    assert_eq!(commit.parent_count(), 2);
    assert_eq!(commit.tree_id(), commit.parent(0).unwrap().tree_id());
}

#[test]
fn unsupported_filter_and_signing_do_not_change_index_or_head() {
    let (dir, mut git, repo) = setup();
    write(dir.path(), ".gitattributes", "*.bin filter=lfs\n");
    write(dir.path(), "data.bin", "raw");
    assert!(git.add(&["data.bin".into()]).is_err());
    assert!(repo.index().unwrap().is_empty());
    write(dir.path(), "note", "ok");
    git.add(&["note".into()]).unwrap();
    repo.config()
        .unwrap()
        .set_bool("commit.gpgSign", true)
        .unwrap();
    assert!(git.commit("blocked", false).is_err());
    assert_eq!(git.head_id().unwrap(), None);
}

#[test]
fn no_ff_with_no_commit_can_be_aborted() {
    let (dir, mut git, repo) = setup();
    let base = git.commit("base", true).unwrap();
    repo.branch("topic", &repo.find_commit(base).unwrap(), false)
        .unwrap();
    repo.set_head("refs/heads/topic").unwrap();
    write(dir.path(), "new", "topic");
    git.add(&["new".into()]).unwrap();
    git.commit("topic", false).unwrap();
    repo.set_head("refs/heads/main").unwrap();
    repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
        .unwrap();
    assert_eq!(
        git.merge("topic", MergeMode::NoFastForward, true, None)
            .unwrap(),
        MergeOutcome::Pending
    );
    assert_eq!(git.head_id().unwrap(), Some(base));
    git.abort_merge().unwrap();
    assert!(!dir.path().join("new").exists());
    assert_eq!(repo.state(), RepositoryState::Clean);
}

#[test]
fn vendored_library_has_no_network_transports() {
    let version = git2::Version::get();
    assert!(version.vendored());
    assert!(!version.ssh() && !version.https());
}

#[test]
fn index_lock_blocks_an_external_writer_without_losing_staged_work() {
    let (dir, git, repo) = setup();
    write(dir.path(), "a", "one");
    git.add(&["a".into()]).unwrap();
    write(dir.path(), "a", "two");
    write(repo.path(), "index.lock", "another writer");
    assert!(git.add(&["a".into()]).is_err());
    let fresh = Repository::open(dir.path()).unwrap();
    let index = fresh.index().unwrap();
    assert_eq!(
        fresh
            .find_blob(index.get_path(Path::new("a"), 0).unwrap().id)
            .unwrap()
            .content(),
        b"one"
    );
    assert_eq!(read(repo.path(), "index.lock"), "another writer");
}

#[test]
fn only_explicit_discard_can_retire_a_checkout_with_a_corrupt_index() {
    let (_dir, mut git, _repo) = setup();
    let base = git.commit("base", true).unwrap();
    let pool = tempdir().unwrap();
    let child = pool.path().join("child");
    git.create_detached("child", &child, base).unwrap();
    let index = Repository::open(&child).unwrap().path().join("index");
    fs::write(index, b"invalid disposable Git index").unwrap();
    let expected = base.to_string();
    assert!(
        git.removal_registration(&child, false, Some(&expected))
            .is_err()
    );
    assert!(
        git.removal_registration(&child, true, Some("changed"))
            .is_err()
    );
    assert_eq!(
        git.removal_registration(&child, true, Some(&expected))
            .unwrap(),
        "child"
    );
}

#[test]
fn unmatched_pathspec_does_not_publish_a_partial_index() {
    let (dir, git, repo) = setup();
    write(dir.path(), "valid", "one");
    assert!(git.add(&["valid".into(), "missing".into()]).is_err());
    assert!(repo.index().unwrap().is_empty());
}

#[test]
fn merge_allows_ignored_runtime_files_without_overwriting_them() {
    let (dir, mut git, repo) = setup();
    let path = dir.path();
    write(path, ".gitignore", ".anywork/\n");
    git.add(&[".".into()]).unwrap();
    let base = git.commit("base", false).unwrap();
    write(path, "incoming", "topic");
    git.add(&["incoming".into()]).unwrap();
    let next = git.commit("topic", false).unwrap();
    repo.reset(
        repo.find_commit(base).unwrap().as_object(),
        git2::ResetType::Hard,
        None,
    )
    .unwrap();
    fs::create_dir(path.join(".anywork")).unwrap();
    write(path, ".anywork/local", "keep");
    assert_eq!(
        git.merge(&next.to_string(), MergeMode::FastForwardOnly, false, None)
            .unwrap(),
        MergeOutcome::FastForward(next)
    );
    assert_eq!(read(path, ".anywork/local"), "keep");
}

#[test]
fn fast_forward_refuses_to_overwrite_ignored_file() {
    let (dir, mut git, repo) = setup();
    let path = dir.path();
    write(path, ".gitignore", "local\n");
    git.add(&[".".into()]).unwrap();
    let base = git.commit("base", false).unwrap();
    write(path, ".gitignore", "");
    write(path, "local", "incoming");
    git.add(&[".".into()]).unwrap();
    let next = git.commit("topic", false).unwrap();
    repo.reset(
        repo.find_commit(base).unwrap().as_object(),
        git2::ResetType::Hard,
        None,
    )
    .unwrap();
    write(path, "local", "mine");
    assert!(
        git.merge(&next.to_string(), MergeMode::FastForwardOnly, false, None)
            .is_err()
    );
    assert_eq!(git.head_id().unwrap(), Some(base));
    assert_eq!(read(path, "local"), "mine");
}
