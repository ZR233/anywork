//! Real archive settlement and durable recovery at the Runtime boundary.

use super::super::StudioRuntime;
use super::test_support::{configure, git_fixture, options};
use crate::studio::ThreadVisibility;
use anyhow::{Context, Result, ensure};
use std::path::Path;

mod private_preparation;

#[tokio::test]
async fn archive_private_preparation_failed_retirement_survives_restart_and_preserves_delivery()
-> Result<()> {
    use crate::studio::{
        store::{
            thread_archive::{ArchivePhase, ArchiveScope},
            thread_preparation::{PreparationBinding, PreparationIdentity},
        },
        worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity},
    };
    use crate::test_support::storage::close_factory;
    use sea_orm::ConnectionTrait;
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let repository = temp.path().join("repository");
    let checkout = temp.path().join("private-worktree");
    tokio::fs::create_dir_all(&repository).await?;
    for args in [
        vec!["init", "--quiet"],
        vec![
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "fixture",
        ],
        vec![
            "worktree",
            "add",
            "--quiet",
            "--detach",
            checkout.to_str().unwrap(),
            "HEAD",
        ],
    ] {
        let output = tokio::process::Command::new("git")
            .args(args)
            .current_dir(&repository)
            .output()
            .await?;
        ensure!(
            output.status.success(),
            "isolated Git fixture: {:?}",
            output
        );
    }
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace = runtime.open_project(&repository).await?;
    let root = runtime
        .create_thread_with_id("private-root", &workspace.id, "root")
        .await?;
    runtime.ensure_thread_owner(&root.id).await?.flush().await?;
    let identity = PreparationIdentity {
        thread_id: "unpublished-physical-child".into(),
        workspace_id: workspace.id.clone(),
        parent_id: Some(root.id.clone()),
        root_id: root.id.clone(),
    };
    let binding = WorkspaceIdentity::canonical(
        WorkspaceEndpoint::Local,
        dunce::canonicalize(&checkout)?
            .to_string_lossy()
            .into_owned(),
    )?;
    runtime
        .store
        .begin_thread_preparation(identity.clone())
        .await?;
    runtime
        .store
        .bind_thread_preparation(&identity.thread_id, &binding)
        .await?;
    let physical = close_factory(&runtime.store)?;
    let owner = physical
        .unpublished_workspace(&identity.thread_id, &checkout)
        .await?;
    let files = pl_tool::workspace::SessionFiles::new(&identity.thread_id);
    let session = checkout.join(files.root());
    for directory in ["artifacts", ".venv", "scratch/.venv"] {
        tokio::fs::create_dir_all(session.join(directory)).await?;
        tokio::fs::write(session.join(directory).join("keep"), directory).await?;
    }
    tokio::fs::write(checkout.join("business"), b"keep worktree").await?;
    // This completed physical preparer never attached storage. Its return is the real stop ACK;
    // retirement is deliberately left pending, and the canonical child has never been published.
    drop(owner);
    runtime
        .store
        .confirm_preparation_stop(&identity.thread_id)
        .await?;
    runtime
        .freeze_thread_archive(
            ArchiveScope::Thread(root.id.clone()),
            std::slice::from_ref(&runtime.store.directory_member(&root.id)?.unwrap()),
            std::slice::from_ref(&identity),
        )
        .await?;
    runtime
        .store
        .database()
        .execute_unprepared(
            "CREATE TRIGGER fail_private_retirement BEFORE UPDATE ON studio_objects
     WHEN NEW.object_kind = 'threadPreparation'
      AND NEW.owner_id = 'unpublished-physical-child'
      AND json_extract(NEW.payload_json, '$.retired') = 1
     BEGIN SELECT RAISE(ABORT, 'injected private retirement ACK failure'); END",
        )
        .await?;
    assert!(
        runtime
            .archive_thread("private-first".into(), root.id.clone())
            .await
            .is_err()
    );
    let pending = runtime
        .store
        .thread_archive(&ArchiveScope::Thread(root.id.clone()))
        .await?
        .unwrap();
    assert_eq!(pending.phase, ArchivePhase::Sealed);
    assert_eq!(pending.private_members.len(), 1);
    assert_eq!(pending.private_members[0].identity, identity);
    assert_eq!(
        pending.private_members[0].binding,
        PreparationBinding::Bound {
            identity: binding.clone()
        }
    );
    assert!(
        !runtime
            .store
            .thread_preparation(&identity.thread_id)
            .await?
            .unwrap()
            .retired
    );
    assert!(
        runtime
            .store
            .read_thread(&identity.thread_id)
            .await?
            .is_none()
    );
    assert!(session.join("scratch/prepared").is_file());
    assert!(
        session.join("artifacts/keep").is_file(),
        "real factory must not dispose the root"
    );
    runtime.shutdown_runtime().await?;
    physical.shutdown().await?;
    drop(physical);
    drop(runtime);

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    assert!(
        runtime
            .session_of(&identity.thread_id)
            .and_then(|session| session.observed_thread(&identity.thread_id))
            .is_none()
    );
    assert!(
        runtime
            .store
            .read_thread(&identity.thread_id)
            .await?
            .is_none()
    );
    // A missing registry/catalog child must not turn the original failed retirement into success.
    assert!(
        runtime
            .archive_thread("private-still-failing".into(), root.id.clone())
            .await
            .is_err()
    );
    assert!(session.join("scratch/prepared").is_file());
    runtime
        .store
        .database()
        .execute_unprepared("DROP TRIGGER fail_private_retirement")
        .await?;
    runtime
        .archive_thread("private-retry".into(), root.id.clone())
        .await?
        .context("archive")?;
    let finished = runtime
        .store
        .thread_archive(&ArchiveScope::Thread(root.id))
        .await?
        .unwrap();
    assert_eq!(finished.phase, ArchivePhase::Published);
    assert_eq!(finished.private_members.len(), 1);
    assert!(finished.private_members[0].retired);
    assert!(
        finished.private_members[0].execution_cleaned && finished.private_members[0].host_cleaned
    );
    assert!(!checkout.join(files.temp()).exists());
    assert!(!session.join("scratch/prepared").exists());
    for directory in ["artifacts", ".venv", "scratch/.venv"] {
        assert_eq!(
            tokio::fs::read(session.join(directory).join("keep")).await?,
            directory.as_bytes()
        );
    }
    assert_eq!(
        tokio::fs::read(checkout.join("business")).await?,
        b"keep worktree"
    );
    let output = tokio::process::Command::new("git")
        .args(["worktree", "list", "--porcelain", "-z"])
        .current_dir(&repository)
        .output()
        .await?;
    assert!(output.status.success());
    let expected = dunce::canonicalize(&checkout)?;
    let mut registered = false;
    for field in String::from_utf8(output.stdout)?.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            registered |= dunce::canonicalize(path)? == expected;
        }
    }
    assert!(registered, "the preserved checkout must remain registered");
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn archive_temp_removes_only_bound_disposable_directories_and_restores_lazily() -> Result<()>
{
    use pl_tool::workspace::SessionFiles;
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let thread = runtime
        .create_thread_with_id("archive-temp", &project.id, "archive")
        .await?;
    let neighbor = runtime
        .create_thread_with_id("neighbor-temp", &project.id, "neighbor")
        .await?;
    runtime
        .ensure_thread_owner(&thread.id)
        .await?
        .flush()
        .await?;
    let files = SessionFiles::new(&thread.id);
    let neighbor_files = SessionFiles::new(&neighbor.id);
    let session = runtime
        .store
        .product()
        .registered_session_paths(&thread.id)?;
    tokio::fs::create_dir_all(session.temp_dir()).await?;
    tokio::fs::write(session.temp_dir().join("transfer"), b"disposable").await?;
    let resources = runtime.store.product().session_resources_dir(&thread.id)?;
    tokio::fs::create_dir_all(&resources).await?;
    tokio::fs::write(resources.join("reliable"), b"keep reliable").await?;
    tokio::fs::write(workspace.join(files.temp()).join("probe"), b"disposable").await?;
    tokio::fs::write(
        workspace.join(files.artifacts()).join("delivery"),
        b"keep artifact",
    )
    .await?;
    tokio::fs::write(
        workspace.join(neighbor_files.temp()).join("active"),
        b"keep neighbor",
    )
    .await?;
    tokio::fs::write(workspace.join("business"), b"keep business").await?;

    runtime
        .archive_thread("archive-temp-operation".into(), thread.id.clone())
        .await?
        .context("archive reply")?;
    assert!(!session.temp_dir().exists());
    assert!(!workspace.join(files.temp()).exists());
    assert!(session.history_database().is_file());
    assert_eq!(
        tokio::fs::read(resources.join("reliable")).await?,
        b"keep reliable"
    );
    assert_eq!(
        tokio::fs::read(workspace.join(files.artifacts()).join("delivery")).await?,
        b"keep artifact"
    );
    assert_eq!(
        tokio::fs::read(workspace.join(neighbor_files.temp()).join("active")).await?,
        b"keep neighbor"
    );
    assert_eq!(
        tokio::fs::read(workspace.join("business")).await?,
        b"keep business"
    );
    let restored = runtime.restore_thread(thread.id.clone()).await?;
    assert!(!restored.archived);
    assert!(
        !workspace.join(files.temp()).exists(),
        "catalog restoration is not execution"
    );
    runtime.ensure_thread_owner(&thread.id).await?;
    assert!(workspace.join(files.commands()).is_dir());
    assert!(!workspace.join(files.temp()).join("probe").exists());
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn archive_temp_failure_survives_restart_and_cold_reads_do_not_recreate_temp() -> Result<()> {
    use crate::studio::store::thread_archive::{ArchivePhase, ArchiveScope};
    use pl_tool::workspace::SessionFiles;
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let thread = runtime
        .create_thread_with_id("retry-temp", &project.id, "retry")
        .await?;
    let files = SessionFiles::new(&thread.id);
    let session = runtime
        .store
        .product()
        .registered_session_paths(&thread.id)?;
    tokio::fs::create_dir_all(session.temp_dir()).await?;
    tokio::fs::write(session.temp_dir().join("transfer"), b"disposable").await?;
    // Catalog refresh also prepares temp directories. Hold its gate only while
    // replacing the directory with the file that makes archive cleanup fail.
    {
        let (gate, _) = runtime
            .session_commands
            .thread_factory
            .tool_operation(&thread.id)?;
        let _guard = gate.lock().await;
        let path = workspace.join(files.temp());
        tokio::fs::remove_dir_all(&path).await?;
        tokio::fs::write(&path, b"wrong kind").await?;
    }
    assert!(
        runtime
            .archive_thread("retry-temp-first".into(), thread.id.clone())
            .await
            .is_err()
    );
    assert_eq!(
        runtime
            .store
            .thread_archive(&ArchiveScope::Thread(thread.id.clone()))
            .await?
            .unwrap()
            .phase,
        ArchivePhase::Saved
    );
    assert_eq!(
        runtime
            .store
            .read_thread(&thread.id)
            .await?
            .unwrap()
            .visibility,
        ThreadVisibility::Active
    );
    runtime.shutdown_runtime().await?;
    drop(runtime);

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    assert_eq!(
        tokio::fs::read(workspace.join(files.temp())).await?,
        b"wrong kind"
    );
    runtime
        .store
        .read_thread(&thread.id)
        .await?
        .context("cold catalog")?;
    assert!(
        runtime
            .session_of(&thread.id)
            .and_then(|session| session.observed_thread(&thread.id))
            .is_none()
    );
    tokio::fs::remove_file(workspace.join(files.temp())).await?;
    runtime
        .archive_thread("retry-temp-second".into(), thread.id.clone())
        .await?
        .context("retry reply")?;
    assert!(!session.temp_dir().exists());
    assert!(!workspace.join(files.temp()).exists());
    assert_eq!(
        runtime
            .store
            .thread_archive(&ArchiveScope::Thread(thread.id))
            .await?
            .unwrap()
            .phase,
        ArchivePhase::Published
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

mod worktree_settlement {
    use super::*;
    use crate::studio::{
        store::thread_preparation::{PreparationBinding, PreparationIdentity},
        worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity},
    };
    use pl_studio_storage::studio_store::directory::DirectoryDelta;

    /// 分支与标签引用；隐藏的归档恢复快照单独核对，不混入这份基线。
    pub(super) async fn visible_refs(repository: &Path) -> Result<String> {
        git_fixture(
            repository,
            &[
                "for-each-ref",
                "--format=%(refname):%(objectname)",
                "refs/heads",
                "refs/tags",
            ],
        )
        .await
    }

    /// 归档恢复快照引用清单（每行一个 refname）。
    pub(super) async fn snapshot_refs(repository: &Path) -> Result<Vec<String>> {
        let listing = git_fixture(
            repository,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/anywork/snapshots",
            ],
        )
        .await?;
        Ok(listing
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }
    #[tokio::test]
    async fn archive_owned_worktrees_wait_for_borrowers_and_git_locks_discard_content_and_preserve_refs()
    -> Result<()> {
        use crate::{
            agent::worktree::{
                ExecutorWorktreeBackend, WorktreeCreateSpec, WorktreeManager, WorktreeOwnership,
            },
            studio::{
                store::thread_archive::{ArchivePhase, ArchiveScope},
                worktree::worktree_lease::{
                    WorktreeLease, WorktreeLeaseOwnerKind, WorktreeLeaseState,
                },
            },
        };
        for root_owned in [true, false] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let repository = temp.path().join("repository");
            tokio::fs::create_dir(&repository).await?;
            git_fixture(&repository, &["init", "--quiet"]).await?;
            git_fixture(
                &repository,
                &[
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--quiet",
                    "--allow-empty",
                    "-m",
                    "fixture",
                ],
            )
            .await?;
            let repository = dunce::canonicalize(repository)?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&repository).await?;
            let manager = WorktreeManager::new(
                home.join("worktrees"),
                repository.clone(),
                std::sync::Arc::new(ExecutorWorktreeBackend::new(
                    pl_remote_helper::Executor::local()?,
                )),
            );
            let head = manager.resolve_head(&repository).await?;
            let owner_id = if root_owned {
                "owned-root"
            } else {
                "owned-private-child"
            };
            let ownership = if root_owned {
                WorktreeOwnership::Session {
                    thread_id: "owned-root".into(),
                }
            } else {
                WorktreeOwnership::Child {
                    child_id: owner_id.into(),
                }
            };
            let handle = manager
                .create(WorktreeCreateSpec {
                    repo_root: repository.clone(),
                    root_thread_id: "owned-root".into(),
                    ownership,
                    base_commit: head.clone(),
                })
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            let identity = WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Local,
                handle.path.to_string_lossy().into_owned(),
            )?;
            let mut lease = WorktreeLease {
                base_ref: None,
                head_commit: None,
                branch_name: None,
                snapshot_ref: None,
                snapshot_commit: None,
                migration_state: pl_studio_storage::worktree_lease::WorktreeMigrationState::None,
                legacy_path: None,
                git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::Bound,
                revision: 1,
                state: WorktreeLeaseState::Prepared,
                owner_kind: if root_owned {
                    WorktreeLeaseOwnerKind::Session
                } else {
                    WorktreeLeaseOwnerKind::Child
                },
                owner_thread_id: owner_id.into(),
                root_thread_id: "owned-root".into(),
                workspace_id: project.id.clone(),
                ssh_alias: None,
                repository_root: repository.to_string_lossy().into_owned(),
                path: identity.root.clone(),
                base_commit: head,
            };
            runtime
                .store
                .bind_workspace_identity(owner_id, &identity)
                .await?;
            runtime
                .workspaces
                .worktrees
                .record_durable(lease.clone())
                .await?;
            lease.transition(WorktreeLeaseState::Active);
            runtime.workspaces.worktrees.record_durable(lease).await?;
            let root = if root_owned {
                let (delta, session, agent) = DirectoryDelta::register_session(
                    pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                        session_id: "owned-root".into(),
                        workspace_id: &project.id,
                        title: "owned",
                        mode: crate::mode::ThreadModeId::auto(),
                        workspace_mode: crate::ThreadWorkspaceMode::Worktree,
                        workspace_path: identity.root.clone(),
                        role: crate::config::ROOT_AGENT_ROUTE_KEY,
                    },
                );
                runtime
                    .workspaces
                    .directory_state
                    .commit_directory(delta)
                    .await?;
                let root = crate::studio::ThreadRecord::from_directory_thread(
                    crate::studio::records::thread_projection(&session, &agent, |id| {
                        runtime
                            .store
                            .product()
                            .catalog()
                            .get_agent(id)
                            .map(|agent| agent.thread_id)
                    })?,
                );
                runtime.ensure_thread_owner(&root.id).await?;
                root
            } else {
                let root = runtime
                    .create_thread_with_id("owned-root", &project.id, "local root")
                    .await?;
                let preparation = PreparationIdentity {
                    thread_id: owner_id.into(),
                    workspace_id: project.id.clone(),
                    parent_id: Some(root.id.clone()),
                    root_id: root.id.clone(),
                };
                runtime.store.begin_thread_preparation(preparation).await?;
                runtime
                    .store
                    .bind_thread_preparation(owner_id, &identity)
                    .await?;
                runtime.store.confirm_preparation_stop(owner_id).await?;
                runtime
                    .store
                    .confirm_preparation_retirement(owner_id)
                    .await?;
                root
            };
            runtime.ensure_thread_owner(&root.id).await?.flush().await?;
            let reliable = runtime
                .store
                .product()
                .registered_session_paths(&root.id)?
                .history_database();
            tokio::fs::write(handle.path.join(".gitignore"), b"ignored\n").await?;
            tokio::fs::write(handle.path.join("dirty"), b"untracked content").await?;
            tokio::fs::write(handle.path.join("ignored"), b"ignored content").await?;
            let refs = visible_refs(&repository).await?;
            assert!(
                snapshot_refs(&repository).await?.is_empty(),
                "an active worktree holds no archive snapshot"
            );
            let borrower = runtime
                .workspaces
                .worktrees
                .reserve_workspace("outside-tree", WorkspaceEndpoint::Local)?;
            runtime
                .workspaces
                .worktrees
                .assign_workspace(&borrower, identity.clone())?;
            assert!(
                runtime
                    .archive_thread("borrower-archive".into(), root.id.clone())
                    .await
                    .is_err()
            );
            assert!(handle.path.join("dirty").is_file());
            assert_eq!(
                runtime
                    .store
                    .thread_archive(&ArchiveScope::Thread(root.id.clone()))
                    .await?
                    .unwrap()
                    .phase,
                ArchivePhase::Saved
            );
            drop(borrower);
            let mut legacy = runtime
                .store
                .thread_archive(&ArchiveScope::Thread(root.id.clone()))
                .await?
                .unwrap();
            // Simulate the old Cleaned cut: it acknowledged temp cleanup but did not
            // yet carry worktree responsibility. The borrower failure above occurred
            // before temp cleanup, so establish those real fixture effects first.
            for member in &mut legacy.members {
                for path in [
                    member.host_temp.clone(),
                    Path::new(&member.execution.root)
                        .join(pl_tool::workspace::SessionFiles::new(&member.thread_id).temp()),
                ] {
                    if path.exists() {
                        tokio::fs::remove_dir_all(path).await?;
                    }
                }
                member.host_cleaned = true;
                member.execution_cleaned = true;
            }
            for member in &mut legacy.private_members {
                if member.host_temp.exists() {
                    tokio::fs::remove_dir_all(&member.host_temp).await?;
                }
                if let PreparationBinding::Bound { identity } = &member.binding {
                    let path = Path::new(&identity.root).join(
                        pl_tool::workspace::SessionFiles::new(&member.identity.thread_id).temp(),
                    );
                    if path.exists() {
                        tokio::fs::remove_dir_all(path).await?;
                    }
                }
                member.host_cleaned = true;
                member.execution_cleaned = true;
            }
            legacy.worktrees.clear();
            legacy.phase = ArchivePhase::Cleaned;
            legacy.changed()?;
            runtime.store.save_thread_archive(&legacy).await?;
            git_fixture(
                &repository,
                &["worktree", "lock", handle.path.to_str().unwrap()],
            )
            .await?;
            assert!(
                runtime
                    .archive_thread("locked-archive".into(), root.id.clone())
                    .await
                    .is_err()
            );
            assert!(handle.path.join("dirty").is_file());
            git_fixture(
                &repository,
                &["worktree", "unlock", handle.path.to_str().unwrap()],
            )
            .await?;
            // Forced cleanup must not inspect disposable file content or depend on a healthy index.
            let index = git_fixture(&handle.path, &["rev-parse", "--git-path", "index"]).await?;
            let index = Path::new(index.trim());
            let index = if index.is_absolute() {
                index.to_owned()
            } else {
                handle.path.join(index)
            };
            tokio::fs::write(index, b"invalid disposable Git index").await?;
            assert!(
                git_fixture(&handle.path, &["status", "--porcelain=v1"])
                    .await
                    .is_err()
            );
            runtime
                .archive_thread("discard-archive".into(), root.id.clone())
                .await?
                .context("archive reply")?;
            assert!(!handle.path.exists());
            assert!(reliable.is_file());
            assert_eq!(visible_refs(&repository).await?, refs);
            let snapshots = snapshot_refs(&repository).await?;
            if root_owned {
                assert_eq!(
                    snapshots,
                    vec![format!("refs/anywork/snapshots/{}", root.id)],
                    "archiving a session worktree keeps its uncommitted work in one hidden ref"
                );
            } else {
                assert!(
                    snapshots.is_empty(),
                    "only a session-owned worktree keeps an archive snapshot"
                );
            }
            assert!(repository.is_dir());
            if root_owned {
                let replacement = manager
                    .create(WorktreeCreateSpec {
                        repo_root: repository.clone(),
                        root_thread_id: root.id.clone(),
                        ownership: WorktreeOwnership::Session {
                            thread_id: root.id.clone(),
                        },
                        base_commit: manager.resolve_head(&repository).await?,
                    })
                    .await
                    .map_err(|error| anyhow::anyhow!("{error:?}"))?;
                tokio::fs::write(
                    replacement.path.join("replacement"),
                    b"preserve replacement",
                )
                .await?;
                assert!(
                    runtime
                        .archive_thread("replacement-archive".into(), root.id.clone())
                        .await
                        .is_err()
                );
                assert_eq!(
                    tokio::fs::read(replacement.path.join("replacement")).await?,
                    b"preserve replacement"
                );
                manager
                    .cleanup(
                        &replacement,
                        crate::agent::worktree::WorktreeCleanupPolicy::Discard,
                    )
                    .await?;
                runtime
                    .archive_thread("settle-original-archive".into(), root.id.clone())
                    .await?
                    .context("settled archive")?;
            }
            runtime.restore_thread(root.id.clone()).await?;
            if root_owned {
                // 取消归档重建了工作树，被归档的会话重新可以激活。
                runtime.ensure_thread_owner(&root.id).await?.flush().await?;
                assert!(
                    handle.path.exists(),
                    "restoration rebuilds the session worktree from its archive snapshot"
                );
                assert_eq!(
                    tokio::fs::read(handle.path.join("dirty"))
                        .await
                        .context("restored untracked content")?,
                    b"untracked content",
                    "uncommitted and untracked work returns with the rebuilt checkout"
                );
            } else {
                assert!(
                    !handle.path.exists(),
                    "restoration cannot recreate a removed worktree that kept no snapshot"
                );
            }
            runtime
                .delete_thread("delete-archived-worktrees".into(), root.id.clone())
                .await?
                .context("delete reply")?;
            assert!(!reliable.exists());
            assert!(repository.join(".git").is_dir());
            assert_eq!(visible_refs(&repository).await?, refs);
            assert!(
                snapshot_refs(&repository).await?.is_empty(),
                "permanent deletion keeps no recovery reference behind"
            );
            runtime.shutdown_runtime().await?;
        }
        Ok(())
    }
}

mod worktree_relocation {
    use super::*;
    use crate::agent::worktree::{
        ExecutorWorktreeBackend, WorktreeCreateSpec, WorktreeManager, WorktreeOwnership,
    };
    use crate::studio::worktree::worktree_lease::{
        WorkspaceEndpoint, WorkspaceIdentity, WorktreeLease, WorktreeLeaseOwnerKind,
        WorktreeLeaseState, load_leases,
    };
    use pl_studio_storage::studio_store::directory::DirectoryDelta;
    use pl_studio_storage::worktree_lease::WorktreeMigrationState;
    use std::path::PathBuf;

    /// 一个真实的会话工作树夹具：真实 Git 仓储、真实 lease 与目录行。
    struct SessionWorktree {
        _temp: tempfile::TempDir,
        home: PathBuf,
        repository: PathBuf,
        runtime: StudioRuntime,
        project_id: String,
        root: crate::studio::ThreadRecord,
        path: PathBuf,
    }

    fn local_manager(pool: PathBuf, repository: &Path) -> Result<WorktreeManager> {
        Ok(WorktreeManager::new(
            pool,
            repository.to_owned(),
            std::sync::Arc::new(ExecutorWorktreeBackend::new(
                pl_remote_helper::Executor::local()?,
            )),
        ))
    }

    impl SessionWorktree {
        async fn new() -> Result<Self> {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let repository = temp.path().join("repository");
            tokio::fs::create_dir(&repository).await?;
            git_fixture(&repository, &["init", "--quiet", "-b", "main"]).await?;
            tokio::fs::write(repository.join("tracked.txt"), b"committed\n").await?;
            git_fixture(&repository, &["add", "."]).await?;
            git_fixture(
                &repository,
                &[
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--quiet",
                    "-m",
                    "fixture",
                ],
            )
            .await?;
            let repository = dunce::canonicalize(repository)?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&repository).await?;
            let manager = local_manager(home.join("worktrees"), &repository)?;
            let head = manager.resolve_head(&repository).await?;
            let handle = manager
                .create(WorktreeCreateSpec {
                    repo_root: repository.clone(),
                    root_thread_id: "worktree-root".into(),
                    ownership: WorktreeOwnership::Session {
                        thread_id: "worktree-root".into(),
                    },
                    base_commit: head.clone(),
                })
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            let identity = WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Local,
                handle.path.to_string_lossy().into_owned(),
            )?;
            let mut lease = WorktreeLease {
                base_ref: None,
                head_commit: Some(head.clone()),
                branch_name: None,
                snapshot_ref: None,
                snapshot_commit: None,
                migration_state: WorktreeMigrationState::None,
                legacy_path: None,
                git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::Bound,
                revision: 1,
                state: WorktreeLeaseState::Prepared,
                owner_kind: WorktreeLeaseOwnerKind::Session,
                owner_thread_id: "worktree-root".into(),
                root_thread_id: "worktree-root".into(),
                workspace_id: project.id.clone(),
                ssh_alias: None,
                repository_root: repository.to_string_lossy().into_owned(),
                path: identity.root.clone(),
                base_commit: head,
            };
            runtime
                .store
                .bind_workspace_identity("worktree-root", &identity)
                .await?;
            runtime
                .workspaces
                .worktrees
                .record_durable(lease.clone())
                .await?;
            lease.transition(WorktreeLeaseState::Active);
            runtime.workspaces.worktrees.record_durable(lease).await?;
            let (delta, session, agent) = DirectoryDelta::register_session(
                pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                    session_id: "worktree-root".into(),
                    workspace_id: &project.id,
                    title: "worktree",
                    mode: crate::mode::ThreadModeId::auto(),
                    workspace_mode: crate::ThreadWorkspaceMode::Worktree,
                    workspace_path: identity.root.clone(),
                    role: crate::config::ROOT_AGENT_ROUTE_KEY,
                },
            );
            runtime
                .workspaces
                .directory_state
                .commit_directory(delta)
                .await?;
            let root = crate::studio::ThreadRecord::from_directory_thread(
                crate::studio::records::thread_projection(&session, &agent, |id| {
                    runtime
                        .store
                        .product()
                        .catalog()
                        .get_agent(id)
                        .map(|agent| agent.thread_id)
                })?,
            );
            runtime.ensure_thread_owner(&root.id).await?.flush().await?;
            let path = handle.path.clone();
            Ok(Self {
                _temp: temp,
                home,
                repository,
                runtime,
                project_id: project.id,
                root,
                path,
            })
        }
    }

    #[tokio::test]
    async fn archived_worktree_snapshot_restores_uncommitted_work_and_delete_removes_it()
    -> Result<()> {
        let fixture = SessionWorktree::new().await?;
        let runtime = &fixture.runtime;
        // 只有未提交与未跟踪内容进入快照；忽略内容留在原处、不随快照回来。
        tokio::fs::write(fixture.path.join("tracked.txt"), b"uncommitted edit\n").await?;
        tokio::fs::write(fixture.path.join(".gitignore"), b"ignored.txt\n").await?;
        tokio::fs::write(fixture.path.join("untracked.txt"), b"untracked work\n").await?;
        tokio::fs::write(fixture.path.join("ignored.txt"), b"ignored work\n").await?;

        let listing = runtime
            .list_workspace_branches(fixture.project_id.clone())
            .await?;
        assert_eq!(listing.current_branch.as_deref(), Some("main"));
        assert!(
            listing
                .branches
                .iter()
                .any(|branch| branch.name == "main" && branch.is_head),
            "the repository's checked out branch is reported as HEAD"
        );

        let before = runtime
            .get_thread_worktree_status(fixture.root.id.clone())
            .await?
            .context("thread worktree status")?;
        assert_eq!(Path::new(&before.path), fixture.path.as_path());
        assert_eq!(
            before.branch_name, None,
            "a new session worktree keeps a detached HEAD"
        );
        assert_eq!(before.dirty, Some(true));
        assert!(!before.has_snapshot);

        runtime
            .archive_thread("archive-snapshot".into(), fixture.root.id.clone())
            .await?
            .context("archive reply")?;
        assert!(
            !fixture.path.exists(),
            "archiving removes the managed checkout"
        );
        assert_eq!(
            super::worktree_settlement::snapshot_refs(&fixture.repository).await?,
            vec![format!("refs/anywork/snapshots/{}", fixture.root.id)],
            "the hidden snapshot keeps the session's uncommitted work"
        );
        runtime.restore_thread(fixture.root.id.clone()).await?;
        assert!(
            fixture.path.exists(),
            "restoring rebuilds the session worktree from its snapshot"
        );
        assert_eq!(
            tokio::fs::read(fixture.path.join("untracked.txt")).await?,
            b"untracked work\n"
        );
        assert_eq!(
            tokio::fs::read(fixture.path.join("tracked.txt")).await?,
            b"uncommitted edit\n",
            "an uncommitted edit of a tracked file returns as an ordinary local change"
        );
        assert!(
            !fixture.path.join("ignored.txt").exists(),
            "ignored content is not part of the archive snapshot"
        );
        let restored = runtime
            .get_thread_worktree_status(fixture.root.id.clone())
            .await?
            .context("restored status")?;
        assert_eq!(
            restored.inspection,
            crate::StudioWorktreeInspection::Available
        );
        assert_eq!(restored.dirty, Some(true));
        assert!(restored.changed_count.unwrap_or_default() >= 1);
        assert!(restored.has_snapshot);
        assert_eq!(restored.state, "active");

        let branched = runtime
            .create_thread_worktree_branch(fixture.root.id.clone(), "feature/demo".into())
            .await?;
        assert_eq!(branched.branch_name.as_deref(), Some("feature/demo"));
        let listing = runtime
            .list_workspace_branches(fixture.project_id.clone())
            .await?;
        assert!(
            listing
                .branches
                .iter()
                .any(|branch| branch.name == "feature/demo" && !branch.is_head),
            "the created branch belongs to the shared repository"
        );

        tokio::fs::remove_dir_all(&fixture.path).await?;
        let missing = runtime
            .get_thread_worktree_status(fixture.root.id.clone())
            .await?
            .context("missing status")?;
        assert_eq!(missing.inspection, crate::StudioWorktreeInspection::Missing);
        let rebuilt = runtime
            .recreate_thread_worktree(fixture.root.id.clone(), None)
            .await?;
        assert_eq!(
            rebuilt.inspection,
            crate::StudioWorktreeInspection::Available
        );
        assert!(fixture.path.exists());
        assert_eq!(rebuilt.branch_name.as_deref(), Some("feature/demo"));

        runtime
            .delete_thread("delete-snapshot".into(), fixture.root.id.clone())
            .await?
            .context("delete reply")?;
        assert!(
            super::worktree_settlement::snapshot_refs(&fixture.repository)
                .await?
                .is_empty(),
            "permanent deletion removes the hidden archive snapshot"
        );
        fixture.runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn archive_and_delete_settle_when_the_managed_worktree_is_already_gone() -> Result<()> {
        let fixture = SessionWorktree::new().await?;
        tokio::fs::remove_dir_all(&fixture.path).await?;
        fixture
            .runtime
            .archive_thread("archive-missing".into(), fixture.root.id.clone())
            .await?
            .context("archive reply")?;
        assert!(!fixture.path.exists());
        fixture
            .runtime
            .delete_thread("delete-missing".into(), fixture.root.id.clone())
            .await?
            .context("delete reply")?;
        fixture.runtime.shutdown_runtime().await?;

        // 主仓库本身不可达时，归档与删除同样完成，不把会话留在无法处理的状态。
        let second = SessionWorktree::new().await?;
        tokio::fs::remove_dir_all(&second.path).await?;
        tokio::fs::remove_dir_all(&second.repository).await?;
        second
            .runtime
            .archive_thread("archive-unreachable".into(), second.root.id.clone())
            .await?
            .context("archive reply without repository")?;
        second
            .runtime
            .delete_thread("delete-unreachable".into(), second.root.id.clone())
            .await?
            .context("delete reply without repository")?;
        second.runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn startup_migration_moves_the_legacy_pool_and_tolerates_a_missing_checkout() -> Result<()>
    {
        let fixture = SessionWorktree::new().await?;
        let runtime = &fixture.runtime;
        let legacy_pool = fixture.repository.join(".anywork/worktrees");
        let legacy_manager = local_manager(legacy_pool.clone(), &fixture.repository)?;
        let head = legacy_manager.resolve_head(&fixture.repository).await?;
        let legacy = legacy_manager
            .create(WorktreeCreateSpec {
                repo_root: fixture.repository.clone(),
                root_thread_id: "legacy-root".into(),
                ownership: WorktreeOwnership::Session {
                    thread_id: "legacy-root".into(),
                },
                base_commit: head.clone(),
            })
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        tokio::fs::write(legacy.path.join("dirty.txt"), b"keep legacy work\n").await?;
        let legacy_identity = WorkspaceIdentity::canonical(
            WorkspaceEndpoint::Local,
            legacy.path.to_string_lossy().into_owned(),
        )?;
        runtime
            .store
            .bind_workspace_identity("legacy-root", &legacy_identity)
            .await?;
        let legacy_lease = WorktreeLease {
            base_ref: None,
            head_commit: Some(head.clone()),
            branch_name: None,
            snapshot_ref: None,
            snapshot_commit: None,
            migration_state: WorktreeMigrationState::PendingLocalMove,
            legacy_path: None,
            git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::Bound,
            revision: 1,
            state: WorktreeLeaseState::Active,
            owner_kind: WorktreeLeaseOwnerKind::Session,
            owner_thread_id: "legacy-root".into(),
            root_thread_id: "legacy-root".into(),
            workspace_id: fixture.project_id.clone(),
            ssh_alias: None,
            repository_root: fixture.repository.to_string_lossy().into_owned(),
            path: legacy_identity.root.clone(),
            base_commit: head.clone(),
        };
        runtime
            .workspaces
            .worktrees
            .persist_lease_fact(legacy_lease)
            .await?;
        let (delta, _session, _agent) = DirectoryDelta::register_session(
            pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                session_id: "legacy-root".into(),
                workspace_id: &fixture.project_id,
                title: "legacy",
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Worktree,
                workspace_path: legacy_identity.root.clone(),
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            },
        );
        runtime
            .workspaces
            .directory_state
            .commit_directory(delta)
            .await?;
        // 另一个待迁移租约的旧检出点早已被删除：迁移只清除标记，不阻断启动。
        let gone = WorktreeLease {
            base_ref: None,
            head_commit: Some(head.clone()),
            branch_name: None,
            snapshot_ref: None,
            snapshot_commit: None,
            migration_state: WorktreeMigrationState::PendingLocalMove,
            legacy_path: None,
            git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::Bound,
            revision: 1,
            state: WorktreeLeaseState::Active,
            owner_kind: WorktreeLeaseOwnerKind::Session,
            owner_thread_id: "legacy-gone".into(),
            root_thread_id: "legacy-gone".into(),
            workspace_id: fixture.project_id.clone(),
            ssh_alias: None,
            repository_root: fixture.repository.to_string_lossy().into_owned(),
            path: legacy_pool
                .join("legacy-gone/repository")
                .to_string_lossy()
                .into_owned(),
            base_commit: head,
        };
        runtime
            .workspaces
            .worktrees
            .persist_lease_fact(gone)
            .await?;

        let leases = load_leases(&runtime.store)
            .await?
            .into_iter()
            .filter(|lease| {
                lease.owner_thread_id == "legacy-root" || lease.owner_thread_id == "legacy-gone"
            })
            .collect::<Vec<_>>();
        assert_eq!(leases.len(), 2);
        let (settled, failed) = crate::studio::worktree::migration::migrate_local_leases(
            &runtime.store,
            &runtime.workspaces.worktrees,
            &runtime.workspaces.directory_state,
            &runtime.workspaces.ssh_manager,
            leases,
        )
        .await;
        assert!(
            failed.is_empty(),
            "one missing legacy checkout must not fail the migration"
        );
        let migrated = settled
            .iter()
            .find(|lease| lease.owner_thread_id == "legacy-root")
            .context("migrated lease")?;
        let expected = fixture.home.join("worktrees/legacy-root/repository");
        assert_eq!(Path::new(&migrated.path), expected.as_path());
        assert_eq!(migrated.migration_state, WorktreeMigrationState::None);
        assert!(
            expected.join("dirty.txt").is_file(),
            "uncommitted work moves with the checkout"
        );
        assert!(
            !legacy.path.exists(),
            "the legacy checkout leaves the repository"
        );
        assert!(
            !legacy_pool.exists(),
            "the retired pool shell is pruned once nothing but its ignore file remained"
        );
        let session_row = runtime
            .store
            .directory_member("legacy-root")?
            .context("session row")?;
        assert_eq!(session_row.session.workspace_path, migrated.path);
        let absent = settled
            .iter()
            .find(|lease| lease.owner_thread_id == "legacy-gone")
            .context("absent lease")?;
        assert_eq!(
            absent.migration_state,
            WorktreeMigrationState::None,
            "a missing legacy checkout only clears its pending marker"
        );
        fixture.runtime.shutdown_runtime().await?;
        Ok(())
    }

    /// 等待一次 Recovery 扫描发布完成，返回它发布的条目。
    async fn published_recovery(
        runtime: &StudioRuntime,
    ) -> Result<Vec<crate::StudioRecoveryIssue>> {
        let observation = runtime.open_recovery_state_observation(Default::default());
        let before = runtime.read_recovery_state().state.revision();
        runtime.retry_recovery().await?;
        tokio::time::timeout(std::time::Duration::from_secs(120), async {
            loop {
                let state = observation
                    .next()
                    .await?
                    .context("recovery observation closed")?
                    .value
                    .state;
                ensure!(
                    state.kind() != crate::ObservedResourceKind::Failed,
                    "{state:?}"
                );
                if state.kind() == crate::ObservedResourceKind::Ready && state.revision() > before {
                    return Ok::<_, anyhow::Error>(state.value().cloned().unwrap_or_default());
                }
                if state.kind() == crate::ObservedResourceKind::Ready {
                    runtime.retry_recovery().await?;
                }
            }
        })
        .await
        .context("Recovery did not publish a completed scan")?
    }

    /// 重建工作树后，工作树、执行校验和工具目录的恢复结果都发布给观察者。
    #[tokio::test]
    async fn recreate_settles_the_recovery_entries_of_a_missing_worktree() -> Result<()> {
        let fixture = SessionWorktree::new().await?;
        let runtime = &fixture.runtime;
        let id = fixture.root.id.clone();
        let lease_id = format!("worktree-lease-{id}");
        let execution_id = format!("execution-workspace:{id}");
        tokio::fs::remove_dir_all(&fixture.path).await?;

        // 真实审计把外部删除记成工作树条目。
        let scanned = published_recovery(runtime).await?;
        assert!(
            scanned.iter().any(|issue| {
                issue.id == lease_id
                    && issue.worktree.as_ref().is_some_and(|preview| {
                        preview.owner_thread_id == id
                            && preview.inspection == crate::StudioWorktreeInspection::Missing
                    })
            }),
            "{scanned:?}"
        );
        // 真实执行前校验把不可用的执行工作区记成阻断项。
        let thread = runtime.sessions().read_thread(&id).await?;
        runtime
            .verify_thread_execution_preparation(&thread, None)
            .await
            .expect_err("a missing worktree must refuse execution");
        assert!(
            runtime
                .recovery_issues()
                .iter()
                .any(|issue| issue.id == execution_id),
            "{:?}",
            runtime.recovery_issues()
        );

        // 固定目录缺失时后台刷新失败的顺序，避免测试依赖首次工具安装时机。
        let observation = runtime.open_recovery_state_observation(Default::default());
        runtime
            .session_commands
            .thread_factory
            .retry_tool_refresh(&id);
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                let state = observation
                    .next()
                    .await?
                    .context("recovery observation closed")?
                    .value
                    .state;
                if state.value().is_some_and(|issues| {
                    issues.iter().any(|issue| {
                        issue.thread_id.as_deref() == Some(&id)
                            && issue.category == crate::StudioRecoveryIssueCategory::ToolCatalog
                    })
                }) {
                    return Ok::<_, anyhow::Error>(());
                }
            }
        })
        .await
        .context("missing worktree did not invalidate tool discovery")??;
        let before = runtime.read_recovery_state().state.revision();
        let rebuilt = runtime.recreate_thread_worktree(id.clone(), None).await?;
        assert_eq!(
            rebuilt.inspection,
            crate::StudioWorktreeInspection::Available
        );
        assert!(fixture.path.exists());

        // 清理结果作为新的 Recovery 修订直接推给客户端，无需等待下一次审计。
        let published = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                let state = observation
                    .next()
                    .await?
                    .context("recovery observation closed")?
                    .value
                    .state;
                ensure!(
                    state.kind() != crate::ObservedResourceKind::Failed,
                    "{state:?}"
                );
                if state.kind() == crate::ObservedResourceKind::Ready && state.revision() > before {
                    let issues = state.value().cloned().unwrap_or_default();
                    if issues
                        .iter()
                        .all(|issue| issue.thread_id.as_deref() != Some(id.as_str()))
                    {
                        return Ok::<_, anyhow::Error>(issues);
                    }
                }
            }
        })
        .await
        .context("the recreated worktree was not published to observers")??;
        assert!(
            published
                .iter()
                .all(|issue| issue.id != lease_id && issue.id != execution_id)
        );
        assert!(
            runtime
                .recovery_issues()
                .iter()
                .all(|issue| issue.thread_id.as_deref() != Some(id.as_str())),
            "{:?}",
            runtime.recovery_issues()
        );
        // 重建后的会话无需重启即可立即再次通过真实执行前校验。
        runtime
            .verify_thread_execution_preparation(&thread, None)
            .await
            .context("the rebuilt checkout must admit execution again")?;
        fixture.runtime.shutdown_runtime().await?;
        Ok(())
    }

    /// 重试遗留迁移成功后，启动阶段为它发布的 Recovery 条目被立即清空。
    #[tokio::test]
    async fn retry_migration_settles_the_recorded_legacy_worktree_entry() -> Result<()> {
        let fixture = SessionWorktree::new().await?;
        let runtime = &fixture.runtime;
        let legacy_pool = fixture.repository.join(".anywork/worktrees");
        let legacy_manager = local_manager(legacy_pool, &fixture.repository)?;
        let head = legacy_manager.resolve_head(&fixture.repository).await?;
        let legacy = legacy_manager
            .create(WorktreeCreateSpec {
                repo_root: fixture.repository.clone(),
                root_thread_id: "legacy-retry".into(),
                ownership: WorktreeOwnership::Session {
                    thread_id: "legacy-retry".into(),
                },
                base_commit: head.clone(),
            })
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let identity = WorkspaceIdentity::canonical(
            WorkspaceEndpoint::Local,
            legacy.path.to_string_lossy().into_owned(),
        )?;
        runtime
            .store
            .bind_workspace_identity("legacy-retry", &identity)
            .await?;
        let prepared = WorktreeLease {
            base_ref: None,
            head_commit: Some(head.clone()),
            branch_name: None,
            snapshot_ref: None,
            snapshot_commit: None,
            migration_state: WorktreeMigrationState::MigrationFailed,
            legacy_path: Some(identity.root.clone()),
            git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::CreateRequested,
            revision: 1,
            state: WorktreeLeaseState::Prepared,
            owner_kind: WorktreeLeaseOwnerKind::Session,
            owner_thread_id: "legacy-retry".into(),
            root_thread_id: "legacy-retry".into(),
            workspace_id: fixture.project_id.clone(),
            ssh_alias: None,
            repository_root: fixture.repository.to_string_lossy().into_owned(),
            path: identity.root.clone(),
            base_commit: head,
        };
        runtime
            .workspaces
            .worktrees
            .record_durable(prepared.clone())
            .await?;
        let mut failed = prepared;
        failed.transition(WorktreeLeaseState::Active);
        runtime
            .workspaces
            .worktrees
            .record_durable(failed.clone())
            .await?;
        let (delta, _session, _agent) = DirectoryDelta::register_session(
            pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                session_id: "legacy-retry".into(),
                workspace_id: &fixture.project_id,
                title: "legacy",
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Worktree,
                workspace_path: identity.root.clone(),
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            },
        );
        runtime
            .workspaces
            .directory_state
            .commit_directory(delta)
            .await?;
        // 启动阶段为失败迁移发布的条目留在该 owner 名下。
        runtime
            .workspaces
            .workspace_recovery
            .publish_worktree_recovery(
                Some("the legacy worktree could not be moved into the worktree pool"),
                &failed,
            )
            .await;
        let entry = "worktree-lease-legacy-retry";
        assert!(
            runtime
                .recovery_issues()
                .iter()
                .any(|issue| issue.id == entry),
            "{:?}",
            runtime.recovery_issues()
        );

        let settled = runtime
            .retry_worktree_migration(
                crate::StudioRecoveryWorktreeOwner::Session,
                "legacy-retry".into(),
            )
            .await?
            .context("settled legacy migration")?;
        assert_eq!(
            settled.inspection,
            crate::StudioWorktreeInspection::Available
        );
        assert_eq!(settled.migration_state, "none");
        assert!(
            runtime
                .recovery_issues()
                .iter()
                .all(|issue| issue.id != entry),
            "{:?}",
            runtime.recovery_issues()
        );
        fixture.runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn native_worktree_archive_and_delete_succeed_with_hooks_lfs_and_large_ignored_trees()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _provider = configure(&home).await?;
        let repository = temp.path().join("repository");
        tokio::fs::create_dir(&repository).await?;
        git_fixture(&repository, &["init", "--quiet", "-b", "main"]).await?;
        tokio::fs::write(repository.join("tracked.txt"), b"initial\n").await?;
        tokio::fs::write(repository.join("to_delete.txt"), b"bye\n").await?;
        tokio::fs::write(
            repository.join(".gitattributes"),
            b"*.bin filter=lfs diff=lfs merge=lfs -text\n",
        )
        .await?;
        tokio::fs::write(repository.join("asset.bin"), b"binary\n").await?;
        tokio::fs::write(repository.join(".gitignore"), b"big_ignored/\n").await?;
        git_fixture(&repository, &["add", "."]).await?;
        git_fixture(
            &repository,
            &[
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--quiet",
                "-m",
                "init",
            ],
        )
        .await?;
        tokio::fs::write(
            repository.join(".git/hooks/post-checkout"),
            b"#!/bin/sh\nexit 0\n",
        )
        .await?;

        let repository = dunce::canonicalize(repository)?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&repository).await?;
        let started = runtime
            .start_new_thread(crate::StudioStartNewThreadRequest {
                workspace_id: project.id.clone(),
                title: Some("native-hooks-lfs-large".into()),
                input: crate::StudioPromptInput {
                    session_references: Vec::new(),
                    input_id: "input-hooks-lfs-large".into(),
                    text: "hello".into(),
                    attachments: vec![],
                },
                mode: crate::mode::ThreadModeId::auto(),
                route: crate::NewThreadModelRoute {
                    account_id: "standalone-fixture".into(),
                    model_id: "standalone-model".into(),
                    effort: None,
                },
                service_tier: None,
                delegation_mode: None,
                delegation_preference: None,
                workspace_mode: crate::ThreadWorkspaceMode::Worktree,
                worktree_base_ref: None,
                options: Default::default(),
                preparation_observer: None,
            })
            .await?;
        let thread_id = started.thread.id.clone();
        let wt_path = PathBuf::from(&started.thread.workspace_path);
        let slot_dir = wt_path.parent().context("worktree slot dir")?.to_owned();
        let handle = runtime.ensure_thread_owner(&thread_id).await?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            if handle
                .snapshot()
                .turns
                .iter()
                .all(|t| t.state != any_agent::thread::TurnState::Running)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // Edit tracked file, delete tracked file, add untracked file, and create >128KB of
        // ignored paths so `preview()` status output would exceed its cap while `verify()` passes.
        tokio::fs::write(wt_path.join("tracked.txt"), b"edited\n").await?;
        tokio::fs::remove_file(wt_path.join("to_delete.txt")).await?;
        tokio::fs::write(wt_path.join("untracked.txt"), b"new\n").await?;
        let big = wt_path.join("big_ignored/a_reasonably_long_directory_name_for_build_cache");
        tokio::fs::create_dir_all(&big).await?;
        for i in 0..2500 {
            std::fs::write(
                big.join(format!("artifact_object_file_number_{i:05}.o")),
                b"x",
            )?;
        }

        runtime
            .archive_thread("arch-hooks-lfs".into(), thread_id.clone())
            .await?
            .context("archive reply")?;
        assert!(!wt_path.exists());
        assert!(!slot_dir.exists(), "empty worktree slot must be pruned");
        assert_eq!(
            super::worktree_settlement::snapshot_refs(&repository).await?,
            vec![format!("refs/anywork/snapshots/{thread_id}")],
            "archive snapshot must still be captured despite hooks, LFS filter, and large ignored trees"
        );

        runtime.restore_thread(thread_id.clone()).await?;
        assert_eq!(
            tokio::fs::read(wt_path.join("tracked.txt")).await?,
            b"edited\n"
        );
        assert_eq!(
            tokio::fs::read(wt_path.join("untracked.txt")).await?,
            b"new\n"
        );
        assert!(!wt_path.join("to_delete.txt").exists());

        runtime
            .delete_thread("del-hooks-lfs".into(), thread_id)
            .await?
            .context("delete reply")?;
        assert!(!wt_path.exists());
        assert!(!slot_dir.exists());
        assert!(
            super::worktree_settlement::snapshot_refs(&repository)
                .await?
                .is_empty()
        );
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn native_worktree_force_delete_cleans_readonly_nested_git_submodules_and_unborn_head()
    -> Result<()> {
        for scenario in [
            "readonly_and_nested_git",
            "submodules_and_unborn_head",
            "cold_restart_dirty",
        ] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _provider = configure(&home).await?;
            let repository = temp.path().join("repository");
            tokio::fs::create_dir(&repository).await?;
            git_fixture(&repository, &["init", "--quiet", "-b", "main"]).await?;
            tokio::fs::write(repository.join("tracked.txt"), b"initial\n").await?;
            if scenario == "submodules_and_unborn_head" {
                tokio::fs::write(
                    repository.join(".gitmodules"),
                    b"[submodule \"sub\"]\n\tpath = sub\n\turl = https://example.invalid/sub.git\n",
                )
                .await?;
            }
            git_fixture(&repository, &["add", "."]).await?;
            git_fixture(
                &repository,
                &[
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--quiet",
                    "-m",
                    "init",
                ],
            )
            .await?;
            let repository = dunce::canonicalize(repository)?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&repository).await?;
            let started = runtime
                .start_new_thread(crate::StudioStartNewThreadRequest {
                    workspace_id: project.id.clone(),
                    title: Some(format!("native-{scenario}")),
                    input: crate::StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: format!("input-{scenario}"),
                        text: "hello".into(),
                        attachments: vec![],
                    },
                    mode: crate::mode::ThreadModeId::auto(),
                    route: crate::NewThreadModelRoute {
                        account_id: "standalone-fixture".into(),
                        model_id: "standalone-model".into(),
                        effort: None,
                    },
                    service_tier: None,
                    delegation_mode: None,
                    delegation_preference: None,
                    workspace_mode: crate::ThreadWorkspaceMode::Worktree,
                    worktree_base_ref: None,
                    options: Default::default(),
                    preparation_observer: None,
                })
                .await?;
            let thread_id = started.thread.id.clone();
            let wt_path = PathBuf::from(&started.thread.workspace_path);
            let slot_dir = wt_path.parent().context("worktree slot dir")?.to_owned();
            let handle = runtime.ensure_thread_owner(&thread_id).await?;
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
            while tokio::time::Instant::now() < deadline {
                if handle
                    .snapshot()
                    .turns
                    .iter()
                    .all(|t| t.state != any_agent::thread::TurnState::Running)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }

            tokio::fs::write(wt_path.join("tracked.txt"), b"dirty edit\n").await?;
            match scenario {
                "readonly_and_nested_git" => {
                    let nested = wt_path.join("subrepo");
                    tokio::fs::create_dir_all(&nested).await?;
                    git_fixture(&nested, &["init", "--quiet"]).await?;
                    tokio::fs::write(nested.join("a.txt"), b"nested\n").await?;
                    let ro = wt_path.join("ro_dir");
                    tokio::fs::create_dir_all(&ro).await?;
                    let ro_file = ro.join("f.txt");
                    tokio::fs::write(&ro_file, b"locked\n").await?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&ro_file, std::fs::Permissions::from_mode(0o444))?;
                        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555))?;
                    }
                    #[cfg(not(unix))]
                    {
                        let mut perms = std::fs::metadata(&ro_file)?.permissions();
                        perms.set_readonly(true);
                        std::fs::set_permissions(&ro_file, perms)?;
                    }
                    runtime
                        .delete_thread(format!("del-{scenario}"), thread_id)
                        .await?
                        .context("delete reply")?;
                    runtime.shutdown_runtime().await?;
                }
                "submodules_and_unborn_head" => {
                    git_fixture(&wt_path, &["checkout", "--orphan", "empty-orphan"]).await?;
                    runtime
                        .delete_thread(format!("del-{scenario}"), thread_id)
                        .await?
                        .context("delete reply")?;
                    runtime.shutdown_runtime().await?;
                }
                "cold_restart_dirty" => {
                    runtime.shutdown_runtime().await?;
                    let restarted = StudioRuntime::initialize(options(&home)).await?;
                    restarted
                        .delete_thread(format!("del-{scenario}"), thread_id)
                        .await?
                        .context("cold delete reply")?;
                    restarted.shutdown_runtime().await?;
                }
                _ => unreachable!(),
            }
            assert!(!wt_path.exists(), "{scenario}: worktree should be removed");
            assert!(
                !slot_dir.exists(),
                "{scenario}: empty worktree slot should be pruned"
            );
        }
        Ok(())
    }
}
