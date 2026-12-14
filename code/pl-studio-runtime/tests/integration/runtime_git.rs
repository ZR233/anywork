//! Only the provider is scripted. The runtime discovers and executes the real
//! workspace tools. Native Git prepares histories and independently checks results.
use crate::support::{self, Environment, git};
use anyhow::{Result, ensure};
use pl_provider_fixture::{Protocol, Step};
use pl_studio_runtime::ThreadWorkspaceMode;
use serde_json::{Value, json};
use std::fs;

fn turn(script: &mut Vec<Step>, prompt: &str, actions: &[(&str, Value, &str)]) {
    let mut id = format!("{prompt}-discover");
    let mut marker = actions[0].0;
    let mut ids = Vec::new();
    for (name, _, _) in actions {
        if !ids.contains(name) {
            ids.push(*name);
        }
    }
    script.push(support::prompt_step(
        prompt,
        script.len(),
        support::tool_reply("api", &id, json!({"full":true,"ids":ids})),
    ));
    for (i, (name, args, expected)) in actions.iter().enumerate() {
        let next = format!("{prompt}-{i}");
        let reply = if expected.starts_with("error:") {
            support::program_error_reply(name, &next, args.clone())
        } else {
            support::program_reply(name, &next, args.clone())
        };
        script.push(Step::tool_output(
            Protocol::ResponsesHttp,
            id,
            marker,
            script.len(),
            reply,
        ));
        id = next;
        marker = expected.trim_start_matches("error:");
    }
    script.push(Step::tool_output(
        Protocol::ResponsesHttp,
        id,
        marker,
        script.len(),
        support::text_reply("done", &format!("{prompt}-done")),
    ));
}

#[tokio::test]
async fn ordinary_directory_to_first_commit_and_index_only_followup() -> Result<()> {
    let mut script = vec![];
    let paths = json!({"pathspec":["note.txt"]});
    turn(
        &mut script,
        "initialize",
        &[
            ("git_init", json!({"initial_branch":"main"}), "head"),
            ("git_status", json!({}), "WT_NEW"),
            ("git_add", paths.clone(), "staged"),
            ("git_diff", json!({"staged":true}), "+first"),
            ("git_reset", paths.clone(), "reset"),
            ("git_status", json!({}), "WT_NEW"),
        ],
    );
    turn(
        &mut script,
        "publish",
        &[
            ("git_add", paths.clone(), "staged"),
            ("git_commit", json!({"message":"first"}), "commit"),
            (
                "git_commit",
                json!({"message":"empty","allow_empty":true}),
                "commit",
            ),
            ("git_init", json!({}), "head"),
        ],
    );
    turn(
        &mut script,
        "stage",
        &[
            ("git_diff", paths.clone(), "+second"),
            ("git_add", paths, "staged"),
        ],
    );
    turn(
        &mut script,
        "snapshot",
        &[
            ("git_commit", json!({"message":"second"}), "commit"),
            (
                "git_diff",
                json!({"revisions":["HEAD~1","HEAD"]}),
                "+second",
            ),
            ("git_diff", json!({}), "+third"),
            ("git_status", json!({"ignored":true}), "IGNORED"),
        ],
    );
    let mut env = Environment::with_git(script).await?;
    let result = async {
        let path = env._temp.path().join("ordinary");
        fs::create_dir(&path)?;
        fs::write(path.join("note.txt"), "first\n")?;
        env.project = env.runtime.open_project(&path).await?;
        ensure!(!path.join(".git").exists());
        let id = env
            .start(ThreadWorkspaceMode::Local, "initialize")
            .await?
            .thread
            .id;
        support::completed(&env, &id, "initialize").await?;
        ensure!(git(&path, &["ls-files"])?.is_empty());
        ensure!(git(&path, &["symbolic-ref", "HEAD"])? == "refs/heads/main");
        git(&path, &["config", "user.name", "Fixture"])?;
        git(&path, &["config", "user.email", "fixture@example.invalid"])?;
        support::submit(&env, &id, "publish").await?;
        ensure!(git(&path, &["rev-list", "--count", "HEAD"])? == "2");
        fs::write(path.join("note.txt"), "second\n")?;
        support::submit(&env, &id, "stage").await?;
        fs::write(path.join("note.txt"), "third\n")?;
        fs::write(path.join(".gitignore"), "ignored.txt\n")?;
        fs::write(path.join("ignored.txt"), "keep")?;
        support::submit(&env, &id, "snapshot").await?;
        ensure!(git(&path, &["show", "HEAD:note.txt"])? == "second");
        ensure!(fs::read_to_string(path.join("note.txt"))? == "third\n");
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn fast_forward_and_pending_two_parent_merge() -> Result<()> {
    let mut script = vec![];
    turn(
        &mut script,
        "advance",
        &[
            (
                "git_merge",
                json!({"commit":"topic","ff_only":true}),
                "fast-forward",
            ),
            ("git_merge", json!({"commit":"topic"}), "up-to-date"),
            (
                "git_commit",
                json!({"message":"empty"}),
                "error:nothing to commit",
            ),
            (
                "git_merge",
                json!({"commit":"next","no_ff":true,"no_commit":true}),
                "in-progress",
            ),
            ("git_status", json!({}), "INDEX_MODIFIED"),
        ],
    );
    turn(
        &mut script,
        "finish",
        &[
            ("git_merge", json!({"continue":true}), "committed"),
            (
                "git_merge",
                json!({"commit":"next","ff_only":true,"no_ff":true}),
                "error:no_ff with ff_only",
            ),
        ],
    );
    let env = Environment::with_git(script).await?;
    let result = async {
        let path = &env.repo;
        git(path, &["switch", "-c", "topic"])?;
        fs::write(path.join("tracked.txt"), "topic\n")?;
        git(path, &["commit", "-am", "topic"])?;
        git(path, &["switch", "-c", "next"])?;
        fs::write(path.join("tracked.txt"), "next\n")?;
        git(path, &["commit", "-am", "next"])?;
        git(path, &["switch", "main"])?;
        let id = env
            .start(ThreadWorkspaceMode::Local, "advance")
            .await?
            .thread
            .id;
        support::completed(&env, &id, "advance").await?;
        ensure!(git(path, &["rev-parse", "HEAD"])? == git(path, &["rev-parse", "topic"])?);
        ensure!(git(path, &["rev-parse", "MERGE_HEAD"])? == git(path, &["rev-parse", "next"])?);
        support::submit(&env, &id, "finish").await?;
        ensure!(
            git(path, &["rev-parse", "HEAD^1", "HEAD^2"])?
                == git(path, &["rev-parse", "topic", "next"])?
        );
        ensure!(git(path, &["status", "--porcelain"])?.is_empty());
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn conflict_abort_preserves_untracked_then_resolve_to_ours() -> Result<()> {
    let mut script = vec![];
    turn(
        &mut script,
        "conflict",
        &[
            (
                "git_merge",
                json!({"commit":"topic","ff_only":true}),
                "error:not a fast-forward",
            ),
            ("git_merge", json!({"commit":"topic"}), "conflicted"),
            ("git_status", json!({}), "CONFLICTED"),
        ],
    );
    turn(
        &mut script,
        "retry",
        &[
            ("git_merge", json!({"abort":true}), "aborted"),
            (
                "git_merge",
                json!({"commit":"topic","no_edit":true}),
                "conflicted",
            ),
        ],
    );
    turn(
        &mut script,
        "resolve",
        &[
            ("git_add", json!({"pathspec":["tracked.txt"]}), "staged"),
            ("git_merge", json!({"continue":true}), "committed"),
        ],
    );
    let env = Environment::with_git(script).await?;
    let result = async {
        let path = &env.repo;
        git(path, &["switch", "-c", "topic"])?;
        fs::write(path.join("tracked.txt"), "theirs\n")?;
        git(path, &["commit", "-am", "theirs"])?;
        git(path, &["switch", "main"])?;
        fs::write(path.join("tracked.txt"), "ours\n")?;
        git(path, &["commit", "-am", "ours"])?;
        let ours = git(path, &["rev-parse", "HEAD"])?;
        let id = env
            .start(ThreadWorkspaceMode::Local, "conflict")
            .await?
            .thread
            .id;
        support::completed(&env, &id, "conflict").await?;
        ensure!(git(path, &["ls-files", "-u"])?.lines().count() == 3);
        fs::write(path.join("keep.txt"), "keep")?;
        support::submit(&env, &id, "retry").await?;
        ensure!(git(path, &["rev-parse", "HEAD"])? == ours);
        fs::write(path.join("tracked.txt"), "ours\n")?;
        support::submit(&env, &id, "resolve").await?;
        ensure!(git(path, &["rev-parse", "HEAD^1"])? == ours);
        ensure!(git(path, &["rev-parse", "HEAD^2"])? == git(path, &["rev-parse", "topic"])?);
        ensure!(git(path, &["diff", "HEAD^1", "HEAD"])?.is_empty());
        ensure!(fs::read_to_string(path.join("keep.txt"))? == "keep");
        ensure!(!path.join(".git/MERGE_HEAD").exists());
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn clean_divergence_then_rejected_pathspec_and_tracked_deletion() -> Result<()> {
    let mut script = vec![];
    turn(
        &mut script,
        "integrate",
        &[
            (
                "git_merge",
                json!({"commit":"topic","message":"combine"}),
                "committed",
            ),
            ("git_status", json!({}), "head"),
        ],
    );
    turn(
        &mut script,
        "reject",
        &[
            (
                "git_add",
                json!({"pathspec":["added","absent"]}),
                "error:pathspec did not match",
            ),
            ("git_diff", json!({"staged":true}), "diff"),
        ],
    );
    let paths = json!({"pathspec":["added"]});
    turn(
        &mut script,
        "deletion",
        &[
            ("git_add", paths.clone(), "staged"),
            ("git_status", json!({}), "INDEX_DELETED"),
            ("git_reset", paths.clone(), "reset"),
            ("git_status", json!({}), "WT_DELETED"),
            ("git_add", paths, "staged"),
            ("git_commit", json!({"message":"remove"}), "commit"),
        ],
    );
    let env = Environment::with_git(script).await?;
    let result = async {
        let path = &env.repo;
        git(path, &["switch", "-c", "topic"])?;
        fs::write(path.join("added"), "topic\n")?;
        git(path, &["add", "added"])?;
        git(path, &["commit", "-m", "topic"])?;
        git(path, &["switch", "main"])?;
        fs::write(path.join("tracked.txt"), "ours\n")?;
        git(path, &["commit", "-am", "ours"])?;
        let id = env
            .start(ThreadWorkspaceMode::Local, "integrate")
            .await?
            .thread
            .id;
        support::completed(&env, &id, "integrate").await?;
        ensure!(git(path, &["log", "-1", "--format=%s"])? == "combine");
        ensure!(git(path, &["rev-parse", "HEAD^2"])? == git(path, &["rev-parse", "topic"])?);
        ensure!(fs::read_to_string(path.join("added"))? == "topic\n");
        fs::remove_file(path.join("added"))?;
        support::submit(&env, &id, "reject").await?;
        ensure!(git(path, &["diff", "--cached"])?.is_empty());
        support::submit(&env, &id, "deletion").await?;
        ensure!(git(path, &["ls-files", "added"])?.is_empty());
        ensure!(git(path, &["status", "--porcelain"])?.is_empty());
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[cfg(target_os = "linux")]
#[test]
fn review_snapshots_compare_only_the_selected_working_files_without_staging() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("repo");
    fs::create_dir_all(root.join("src"))?;
    git(&root, &["init", "-q"])?;
    git(&root, &["config", "user.name", "Fixture"])?;
    git(&root, &["config", "user.email", "fixture@example.invalid"])?;
    fs::write(root.join("src/tracked"), "base\n")?;
    git(&root, &["add", "."])?;
    git(&root, &["commit", "-qm", "base"])?;
    fs::write(root.join("src/tracked"), "staged\n")?;
    git(&root, &["add", "."])?;
    fs::write(root.join("src/tracked"), "first\n")?;
    fs::write(root.join("src/new file"), "new\n")?;
    fs::write(root.join("outside"), "other\n")?;
    let before = || -> Result<_> {
        Ok((
            git(&root, &["rev-parse", "HEAD"])?,
            fs::read(root.join(".git/index"))?,
            git(&root, &["count-objects", "-v"])?,
        ))
    };
    let original = before()?;
    let review = |args: &[&str]| -> Result<String> {
        let output = std::process::Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/assets/skills/subagent-workflow/scripts/review.py"
            ))
            .arg(tmp.path())
            .arg("src")
            .args(args)
            .current_dir(&root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    };
    let first = review(&[])?;
    assert!(first.contains("+first") && first.contains("+new") && !first.contains("outside"));
    let snapshot = first
        .lines()
        .next()
        .unwrap()
        .strip_prefix("snapshot ")
        .unwrap();
    fs::write(root.join("src/tracked"), "second\n")?;
    fs::remove_file(root.join("src/new file"))?;
    let delta = review(&["--since", snapshot])?;
    assert!(delta.contains("-first") && delta.contains("+second") && delta.contains("-new"));
    assert_eq!(before()?, original);
    git(&root, &["commit", "-qm", "changed HEAD"])?;
    assert!(review(&["--since", snapshot]).is_err());
    Ok(())
}
