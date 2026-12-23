use super::*;
use crate::studio::runtime::thread_service::test_support::{configure, options, request};
use pl_studio_session::session_draft::{Journal, read_json};
use pl_studio_storage::studio_store::directory::{DirectoryDelta, SessionDirectoryUpsert};
use std::sync::Arc;

#[tokio::test]
async fn deleting_the_started_session_does_not_block_opening_a_new_draft() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let draft = save_native_draft(&runtime, &project.id, "first session").await?;
    let first = DraftStartRequest {
        thread_id: draft.identity.thread_id.clone(),
        workspace_id: project.id.clone(),
        expected_revision: draft.revision,
        operation_id: "first-session-before-delete".into(),
    };
    let result = runtime.submit_session_draft(first.clone(), None).await?;
    assert!(matches!(result, DraftStartState::Settled { .. }));
    let paths = runtime.store.product().paths();
    assert!(read_draft_scope(paths)?.is_none());
    assert_eq!(runtime.read_draft_start(first.clone()).await?, Some(result));
    let newer = DraftStartRequest {
        thread_id: ThreadId::new("thread-newer-scope")?,
        operation_id: "newer-operation".into(),
        ..first.clone()
    };
    write_start_scope(paths, &newer)?;
    assert!(runtime.read_draft_start(first.clone()).await?.is_some());
    assert_eq!(
        read_draft_scope(paths)?.and_then(|scope| scope.start),
        Some(newer)
    );

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while runtime
            .session_commands
            .domain
            .thread_is_busy(first.thread_id.as_str())
            .await?
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;

    // Recreate an interrupted handoff without reopening the composer. Freeze the
    // attempt at dispatch to exercise deletion even when the outcome is unknown.
    let start = DraftStart::bind(paths.clone(), first.clone())?;
    start.advance(DraftStartState::InputDispatching)?;
    write_start_scope(paths, &first)?;

    runtime
        .delete_thread(
            "remove-first-session".into(),
            draft.identity.thread_id.to_string(),
        )
        .await?
        .context("first session was deleted")?;

    let next = runtime.sessions().get_or_create_session_draft().await?;
    assert_ne!(next.identity, draft.identity);
    assert!(next.active_start.is_none());
    assert_eq!(
        runtime.sessions().get_or_create_session_draft().await?,
        next
    );
    for error in [
        runtime
            .read_draft_start(first.clone())
            .await
            .expect_err("deleted receipt"),
        runtime
            .submit_session_draft(first, None)
            .await
            .expect_err("deleted attempt"),
    ] {
        assert_eq!(
            error.downcast_ref::<StudioError>().map(|error| error.code),
            Some(StudioErrorCode::NotFound)
        );
    }
    let next = save_native_draft(&runtime, &project.id, "second session").await?;
    let next_request = DraftStartRequest {
        thread_id: next.identity.thread_id.clone(),
        workspace_id: project.id,
        expected_revision: next.revision,
        operation_id: "second-session-after-delete".into(),
    };
    let outcome = runtime
        .submit_session_draft(next_request.clone(), None)
        .await?;
    assert!(matches!(outcome, DraftStartState::Settled { .. }));
    runtime.shutdown_runtime().await?;
    let restarted = StudioRuntime::initialize(options(&home)).await?;
    assert_eq!(
        restarted.read_draft_start(next_request).await?,
        Some(outcome)
    );
    assert_ne!(
        restarted
            .sessions()
            .get_or_create_session_draft()
            .await?
            .identity,
        next.identity
    );
    restarted.shutdown_runtime().await?;
    Ok(())
}

async fn save_native_draft(
    runtime: &StudioRuntime,
    workspace_id: &str,
    text: &str,
) -> Result<SessionDraft> {
    let draft = runtime.sessions().get_or_create_session_draft().await?;
    runtime
        .sessions()
        .save_session_draft(
            draft.identity.thread_id,
            draft.revision,
            SessionDraftContent {
                workspace_id: Some(workspace_id.to_owned()),
                text: text.into(),
                backend: DraftBackend::Native {
                    route: Some(request(ThreadWorkspaceMode::Local).route),
                    service_tier: None,
                },
                ..Default::default()
            },
        )
        .await
}

fn write_start_scope(paths: &StudioPaths, request: &DraftStartRequest) -> Result<()> {
    write_json(
        paths,
        &paths.draft_scope_file()?,
        &DraftScope {
            thread_id: request.thread_id.clone(),
            discarding: false,
            reopening: false,
            reopen_workspace: None,
            start: Some(request.clone()),
        },
    )
}

#[tokio::test]
async fn failed_scope_io_preserves_formal_data_until_delete_can_resume() -> Result<()> {
    let _tracing = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .with_ansi(false)
            .finish(),
    );
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let draft = save_native_draft(&runtime, &project.id, "keep the receipt").await?;
    let request = DraftStartRequest {
        thread_id: draft.identity.thread_id,
        workspace_id: project.id,
        expected_revision: draft.revision,
        operation_id: "scope-delete-recovery".into(),
    };
    let state = runtime.submit_session_draft(request.clone(), None).await?;
    let paths = runtime.store.product().paths().clone();
    let start = DraftStart::bind(paths.clone(), request.clone())?;
    let root = request.thread_id.to_string();
    {
        let pl_studio_session::session_draft::StartClaim::New(in_flight) = runtime
            .session_commands
            .domain
            .claim_first_input(Arc::new(DraftStart::bind(paths.clone(), request.clone())?))
            .await?
        else {
            anyhow::bail!("first input was already active")
        };
        let error = runtime
            .delete_thread("scope-delete".into(), root.clone())
            .await
            .expect_err("deletion must reject a concurrent operation");
        assert_eq!(
            error.downcast_ref::<StudioError>().map(|error| error.code),
            Some(StudioErrorCode::Busy)
        );
        assert!(
            runtime
                .store
                .product()
                .thread_delete(&root)
                .await?
                .is_none()
        );
        drop(in_flight);
    }

    write_start_scope(&paths, &request)?;
    let scope = paths.draft_scope_file()?;
    let saved = std::fs::read(&scope)?;
    std::fs::remove_file(&scope)?;
    std::fs::create_dir(&scope)?;
    let mut attempt = DraftStart::bind(paths.clone(), request.clone())?;
    attempt.set_scope_lock(runtime.sessions().draft_scope_lock().clone());
    Arc::new(attempt).commit_state(state.clone()).await?;
    assert_eq!(
        runtime.read_draft_start(request.clone()).await?,
        Some(state.clone())
    );
    assert!(
        runtime
            .delete_thread("scope-delete".into(), root.clone())
            .await
            .is_err()
    );
    assert!(start.target().join("first-input.json").is_file());
    assert_eq!(
        start
            .journal()?
            .context("receipt survived deletion failure")?
            .state,
        state
    );
    let removal = runtime
        .store
        .product()
        .thread_delete(&root)
        .await?
        .context("sealed deletion")?;
    assert!(matches!(
        removal.phase,
        pl_studio_storage::thread_delete::DeletePhase::Sealed
    ));
    std::fs::remove_dir(&scope)?;
    std::fs::write(&scope, saved)?;
    runtime
        .sessions()
        .retire_deleted_session_scope(&removal)
        .await?;
    assert!(read_draft_scope(&paths)?.is_none());
    assert!(start.target().is_dir());
    runtime.shutdown_runtime().await.with_context(|| {
        format!(
            "shutdown of sealed deletion: persistence {:?}",
            runtime.store.product().thread_persistence().snapshot()
        )
    })?;

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    runtime
        .delete_thread("scope-delete".into(), root)
        .await?
        .context("resumed deletion")?;
    assert!(!start.target().exists());
    assert_ne!(
        runtime
            .sessions()
            .get_or_create_session_draft()
            .await?
            .identity
            .thread_id,
        request.thread_id
    );
    runtime.shutdown_runtime().await.with_context(|| {
        format!(
            "shutdown after resumed deletion: persistence {:?}",
            runtime.store.product().thread_persistence().snapshot()
        )
    })?;
    Ok(())
}

#[tokio::test]
async fn startup_quarantines_an_orphan_but_preserves_directories_and_obligations() -> Result<()> {
    for case in ["orphan", "overlap", "preparation"] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("studio");
        let _provider = configure(&home).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let paths = runtime.store.product().paths().clone();
        let request = DraftStartRequest {
            thread_id: ThreadId::new("thread-123-1")?,
            workspace_id: "workspace-repro".into(),
            expected_revision: 1,
            operation_id: "input-repro".into(),
        };
        let start = DraftStart::bind(paths.clone(), request.clone())?;
        if case == "overlap" {
            std::fs::create_dir_all(start.source().join("resources"))?;
            std::fs::write(
                start.source().join("resources/saved.txt"),
                b"draft attachment",
            )?;
            std::fs::create_dir_all(start.target())?;
        }
        if case == "preparation" {
            runtime
                .store
                .record_thread_preparation(
                    crate::studio::store::thread_preparation::PreparationIdentity {
                        thread_id: request.thread_id.to_string(),
                        workspace_id: request.workspace_id.clone(),
                        parent_id: None,
                        root_id: request.thread_id.to_string(),
                    },
                    false,
                )
                .await?;
        }
        runtime.shutdown_runtime().await?;
        write_start_scope(&paths, &request)?;
        let scope_path = paths.draft_scope_file()?;
        let original = std::fs::read(&scope_path)?;

        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let quarantine = scope_path.parent().unwrap().join("quarantine");
        if case == "orphan" {
            let backup = std::fs::read_dir(&quarantine)?
                .next()
                .context("quarantine copy missing")??
                .path();
            assert_eq!(std::fs::read(backup)?, original);
            assert!(read_draft_scope(&paths)?.is_none());
            let draft = runtime.sessions().get_or_create_session_draft().await?;
            assert_ne!(draft.identity.thread_id, request.thread_id);
            let project_path = temp.path().join("workspace");
            std::fs::create_dir(&project_path)?;
            let project = runtime.open_project(&project_path).await?;
            let draft = save_native_draft(&runtime, &project.id, "after legacy recovery").await?;
            let fresh = DraftStartRequest {
                thread_id: draft.identity.thread_id,
                workspace_id: project.id,
                expected_revision: draft.revision,
                operation_id: "after-legacy-recovery".into(),
            };
            let receipt = runtime.submit_session_draft(fresh.clone(), None).await?;
            assert!(matches!(receipt, DraftStartState::Settled { .. }));
            runtime.shutdown_runtime().await?;
            let restarted = StudioRuntime::initialize(options(&home)).await?;
            assert_eq!(restarted.read_draft_start(fresh).await?, Some(receipt));
            assert_eq!(std::fs::read_dir(&quarantine)?.count(), 1);
            restarted.shutdown_runtime().await?;
            continue;
        } else {
            let error = runtime
                .sessions()
                .get_or_create_session_draft()
                .await
                .expect_err(case);
            assert_eq!(
                error.downcast_ref::<StudioError>().map(|error| error.code),
                Some(StudioErrorCode::Conflict)
            );
            assert_eq!(std::fs::read(scope_path)?, original);
            assert!(!quarantine.exists());
            if case == "overlap" {
                assert_eq!(
                    std::fs::read(start.source().join("resources/saved.txt"))?,
                    b"draft attachment"
                );
                assert!(start.target().is_dir());
            }
        }
        runtime.shutdown_runtime().await?;
    }
    Ok(())
}

#[tokio::test]
async fn unavailable_worktree_root_leaves_the_draft_editable_and_unpublished() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let mut draft = save_native_draft(&runtime, &project.id, "keep this input").await?;
    draft.content.workspace_mode = ThreadWorkspaceMode::Worktree;
    let draft = runtime
        .sessions()
        .save_session_draft(draft.identity.thread_id, draft.revision, draft.content)
        .await?;
    let request = DraftStartRequest {
        thread_id: draft.identity.thread_id.clone(),
        workspace_id: project.id,
        expected_revision: draft.revision,
        operation_id: "native-worktree-unavailable".into(),
    };
    let unavailable = temp.path().join("workspace-offline");
    let resolving_events = Arc::new(AtomicUsize::new(0));
    let observer: ThreadPreparationObserver = {
        let workspace = workspace.clone();
        let unavailable = unavailable.clone();
        let resolving_events = resolving_events.clone();
        Arc::new(move |progress| {
            if progress.stage == crate::ThreadPreparationStage::ResolvingRepository
                && resolving_events.fetch_add(1, Ordering::Relaxed) == 0
            {
                std::fs::rename(&workspace, &unavailable)
                    .expect("move the isolated workspace after preflight");
            }
        })
    };
    let error = runtime
        .submit_session_draft(request.clone(), Some(observer))
        .await
        .expect_err("worktree preparation must fail when the root becomes unavailable");
    assert_eq!(
        resolving_events.load(Ordering::Relaxed),
        1,
        "the workspace fault must be triggered by exactly one ResolvingRepository event"
    );
    assert!(format!("{error:#}").contains("workspace directory not found"));
    std::fs::rename(unavailable, workspace)?;
    let paths = runtime.store.product().paths();
    assert!(
        !paths
            .session_paths(&request.workspace_id, request.thread_id.as_str())?
            .root()
            .try_exists()?
    );
    assert!(
        runtime
            .find_owned_thread(request.thread_id.as_str())?
            .is_none()
    );
    let worktrees = &runtime.workspaces.worktrees;
    assert!(worktrees.get(request.thread_id.as_str()).is_none());
    assert!(!worktrees.is_creating(request.thread_id.as_str()));
    assert!(runtime.read_draft_start(request).await?.is_none());
    assert_eq!(
        runtime.sessions().get_or_create_session_draft().await?,
        draft
    );
    let mut edited = draft.content;
    edited.text.push_str(" after fixing the workspace");
    let saved = runtime
        .sessions()
        .save_session_draft(draft.identity.thread_id, draft.revision, edited.clone())
        .await?;
    assert_eq!(saved.content, edited);
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn native_restart_after_manifest_write_reuses_the_frozen_root() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let draft = runtime.sessions().get_or_create_session_draft().await?;
    let draft = runtime
        .sessions()
        .save_session_draft(
            draft.identity.thread_id,
            draft.revision,
            SessionDraftContent {
                workspace_id: Some(project.id.clone()),
                text: "hello".into(),
                backend: DraftBackend::Native {
                    route: Some(request(ThreadWorkspaceMode::Local).route),
                    service_tier: None,
                },
                ..Default::default()
            },
        )
        .await?;
    let request = DraftStartRequest {
        thread_id: draft.identity.thread_id.clone(),
        workspace_id: project.id.clone(),
        expected_revision: draft.revision,
        operation_id: "native-manifest-restart".into(),
    };
    let observer: ThreadPreparationObserver = {
        let runtime = runtime.clone();
        let request = request.clone();
        Arc::new(move |progress| {
            if progress.stage == crate::ThreadPreparationStage::PreparingWorkspace {
                assert!(runtime.cancel_session_draft_start(&request));
            }
        })
    };
    assert!(
        runtime
            .submit_session_draft(request.clone(), Some(observer))
            .await
            .is_err()
    );
    assert_eq!(
        runtime.sessions().get_or_create_session_draft().await?,
        draft
    );
    assert!(runtime.read_draft_start(request.clone()).await?.is_none());
    let start = Arc::new(DraftStart::bind(
        runtime.store.product().paths().clone(),
        request.clone(),
    )?);
    let root = start.begin(crate::DelegationSettings::default())?;
    start.promote(&project.path).await?;
    let (_, session, _) = DirectoryDelta::register_session_with_identity(
        SessionDirectoryUpsert {
            session_id: root.identity.session_id.to_string(),
            workspace_id: &project.id,
            title: "hello",
            mode: draft.content.mode,
            workspace_mode: ThreadWorkspaceMode::Local,
            workspace_path: project.path,
            role: crate::config::ROOT_AGENT_ROUTE_KEY,
        },
        root.identity,
        root.created_at,
    )?;
    runtime
        .store
        .product()
        .prepare_root_session_manifest(request.thread_id.as_str(), &session)
        .await?;
    let manifest = runtime
        .store
        .product()
        .paths()
        .session_paths(&request.workspace_id, request.thread_id.as_str())?
        .session_manifest();
    let bytes = std::fs::read(&manifest)?;
    assert!(
        runtime
            .find_owned_thread(request.thread_id.as_str())?
            .is_none()
    );
    runtime.shutdown_runtime().await?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while crate::studio::ids::unix_seconds() <= root.created_at {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let result = runtime.submit_session_draft(request.clone(), None).await?;
    assert!(matches!(&result, DraftStartState::Settled { receipt }
        if receipt.thread.id == request.thread_id.as_str() && receipt.submission.input_id == request.operation_id));
    assert_eq!(std::fs::read(manifest)?, bytes);
    assert_eq!(runtime.submit_session_draft(request, None).await?, result);
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn direct_start_returns_its_original_receipt_without_using_desktop_scope() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let desktop = runtime.sessions().get_or_create_session_draft().await?;
    let request = request(ThreadWorkspaceMode::Local);
    let first = runtime
        .create_thread_command(project.id.clone(), request.clone(), None)
        .await?;
    let second = runtime
        .create_thread_command(project.id.clone(), request.clone(), None)
        .await?;
    assert_eq!(first, second);
    assert_eq!(
        runtime.sessions().get_or_create_session_draft().await?,
        desktop
    );
    let mut conflicting = request.clone();
    conflicting.input.text.push_str(" changed");
    assert!(
        runtime
            .create_thread_command(project.id.clone(), conflicting, None)
            .await
            .is_err()
    );
    let paths = runtime.store.product().paths().clone();
    runtime.shutdown_runtime().await?;

    // Reproduce interruption after the input was accepted but before the journal receipt.
    let journal_path = paths
        .session_paths(&project.id, &first.thread.id)?
        .root()
        .join("first-input.json");
    let mut journal =
        read_json::<Journal>(&paths, &journal_path)?.context("direct operation journal")?;
    journal.state = DraftStartState::InputDispatching;
    write_json(&paths, &journal_path, &journal)?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let recovered = runtime
        .create_thread_command(project.id, request, None)
        .await?;
    assert_eq!(recovered.submission, first.submission);
    assert_eq!(recovered.thread.id, first.thread.id);
    assert_eq!(
        runtime.sessions().get_or_create_session_draft().await?,
        desktop
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn absent_standalone_reservation_can_be_edited_and_discarded() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let draft = runtime.sessions().get_or_create_session_draft().await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let draft = runtime
        .sessions()
        .save_session_draft(
            draft.identity.thread_id,
            draft.revision,
            SessionDraftContent {
                workspace_id: Some(project.id.clone()),
                text: "retain the unsent input".into(),
                ..Default::default()
            },
        )
        .await?;
    let request = DraftStartRequest {
        thread_id: draft.identity.thread_id.clone(),
        workspace_id: project.id,
        expected_revision: draft.revision,
        operation_id: "reserved-directory".into(),
    };
    let start = DraftStart::bind(runtime.store.product().paths().clone(), request.clone())?;
    start.begin(crate::DelegationSettings::default())?;
    let path = workspace.join("reserved");
    start.advance(DraftStartState::WorkspacePrepared {
        workspace_path: path.to_str().context("test reservation")?.to_owned(),
    })?;
    // An existing entry is an unresolved resource and cannot be discarded on
    // the assumption that the failed mkdir owned it.
    std::fs::write(&path, b"unknown entry")?;
    start.release_unprepared_if_frozen()?;
    assert_eq!(
        runtime
            .sessions()
            .get_or_create_session_draft()
            .await?
            .active_start,
        Some(request.clone())
    );
    assert_eq!(std::fs::read(&path)?, b"unknown entry");

    std::fs::remove_file(&path)?;
    start.release_unprepared_if_frozen()?;
    assert_eq!(
        runtime.sessions().get_or_create_session_draft().await?,
        draft
    );
    let mut content = draft.content;
    content.text.push_str(" after changing settings");
    let next = runtime
        .sessions()
        .save_session_draft(draft.identity.thread_id, draft.revision, content)
        .await?;
    runtime
        .sessions()
        .discard_session_draft(next.identity.thread_id.clone(), next.revision)
        .await?;
    assert_ne!(
        runtime
            .sessions()
            .get_or_create_session_draft()
            .await?
            .identity,
        next.identity
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn failed_attachment_publication_preserves_the_first_draft_and_sends_nothing() -> Result<()> {
    use crate::studio::store::attachment::AttachmentWriteFault;

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let draft = save_native_draft(&runtime, &project.id, "preserve the draft").await?;
    let body = b"arbitrary\0file";
    let draft = runtime
        .add_session_draft_attachments(
            draft.identity.thread_id,
            draft.revision,
            "stage-file".into(),
            vec![crate::ComposerAttachmentSource::Bytes {
                filename: "sample.bin".into(),
                bytes: body.as_slice().into(),
            }],
        )
        .await?;
    let thread_id = draft.identity.thread_id.clone();
    runtime
        .store
        .fail_attachment_write(thread_id.as_str(), AttachmentWriteFault::BeforeReplace);
    let request = DraftStartRequest {
        thread_id: thread_id.clone(),
        workspace_id: project.id,
        expected_revision: draft.revision,
        operation_id: "failed-publication".into(),
    };
    let state = runtime.submit_session_draft(request, None).await?;
    let DraftStartState::NativeNeedsInput { error, .. } = state else {
        anyhow::bail!("expected a recoverable draft after a storage failure");
    };
    assert_eq!(error.code, crate::StudioErrorCode::Storage);
    assert!(error.message.contains("disk space"), "{error:?}");
    assert!(error.retryable);
    assert!(provider.recorded().is_empty());
    assert!(
        runtime
            .store
            .list_thread_attachments(thread_id.as_str())
            .await?
            .is_empty()
    );
    let retry = runtime
        .sessions()
        .read_session_retry_input(thread_id.clone())
        .await?
        .context("missing retry draft")?;
    assert_eq!(retry.content, draft.content);
    assert_eq!(retry.attachments, draft.attachments);
    assert_eq!(
        runtime
            .sessions()
            .read_session_draft_attachment(thread_id, draft.attachments[0].id.clone(),)
            .await?,
        body
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn native_reconciles_first_attachment_after_losing_the_journal_receipt() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let original = temp.path().join("original.txt");
    let body = b"immutable first attachment";
    std::fs::write(&original, body)?;
    let draft = save_native_draft(&runtime, &project.id, "recover first attachment").await?;
    let draft = runtime
        .add_session_draft_attachments(
            draft.identity.thread_id,
            draft.revision,
            "stage-attachment".into(),
            vec![crate::ComposerAttachmentSource::LocalFile {
                path: original.clone(),
                security_bookmark: None,
            }],
        )
        .await?;
    let attachment = draft.attachments[0].id.clone();
    let request = DraftStartRequest {
        thread_id: draft.identity.thread_id,
        workspace_id: project.id,
        expected_revision: draft.revision,
        operation_id: "native-accepted-attachment".into(),
    };
    let paths = runtime.store.product().paths().clone();
    let manifest = paths
        .session_paths(&request.workspace_id, request.thread_id.as_str())?
        .session_manifest();
    let start = DraftStart::bind(paths, request.clone())?;
    let state = runtime.submit_session_draft(request.clone(), None).await?;
    assert!(matches!(state, DraftStartState::Settled { .. }));
    runtime.shutdown_runtime().await?;
    let original_manifest = std::fs::read(&manifest)?;
    start.advance(DraftStartState::InputDispatching)?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let recovered = runtime.submit_session_draft(request.clone(), None).await?;
    let (DraftStartState::Settled { receipt: first }, DraftStartState::Settled { receipt: second }) =
        (state, &recovered)
    else {
        anyhow::bail!("native acceptance was not recovered");
    };
    assert_eq!(first.submission, second.submission);
    assert_eq!(second.submission.input_id, request.operation_id);
    assert_eq!(
        runtime.submit_session_draft(request.clone(), None).await?,
        recovered
    );
    assert!(!start.source().exists());
    assert_eq!(std::fs::read(&manifest)?, original_manifest);
    assert_eq!(std::fs::read(original)?, body);
    assert_eq!(
        runtime
            .sessions()
            .read_session_draft_attachment(request.thread_id.clone(), attachment.clone())
            .await?,
        body
    );
    runtime.shutdown_runtime().await?;
    let calls_before_retry = provider.recorded().len();
    let mut unknown = request;
    unknown.operation_id = "dispatch-without-acceptance".into();
    let journal_path = start.target().join("first-input.json");
    let mut journal =
        read_json::<Journal>(start.paths(), &journal_path)?.context("first input journal")?;
    journal.state = DraftStartState::InputDispatching;
    journal.request = unknown.clone();
    write_json(start.paths(), &journal_path, &journal)?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    assert!(matches!(
        runtime.submit_session_draft(unknown.clone(), None).await?,
        DraftStartState::InputDispatching
    ));
    assert_eq!(provider.recorded().len(), calls_before_retry);
    assert_eq!(
        runtime
            .sessions()
            .read_session_draft_attachment(unknown.thread_id, attachment)
            .await?,
        body
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn workspace_draft_forbids_workspace_mutation_reads_attachment_and_migrates_legacy_scope()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace_a = temp.path().join("workspace-a");
    let workspace_b = temp.path().join("workspace-b");
    std::fs::create_dir(&workspace_a)?;
    std::fs::create_dir(&workspace_b)?;
    let project_a = runtime.open_project(&workspace_a).await?;
    let project_b = runtime.open_project(&workspace_b).await?;

    // Workspace-scoped draft rejects mutating its bound workspace_id.
    let draft_a = runtime
        .sessions()
        .get_or_create_session_draft_for_workspace(Some(project_a.id.clone()))
        .await?;
    assert_eq!(
        draft_a.content.workspace_id.as_deref(),
        Some(project_a.id.as_str())
    );
    let mutate_err = runtime
        .sessions()
        .save_session_draft(
            draft_a.identity.thread_id.clone(),
            draft_a.revision,
            SessionDraftContent {
                workspace_id: Some(project_b.id.clone()),
                text: "cross-workspace mutation".into(),
                ..Default::default()
            },
        )
        .await
        .expect_err("bound workspace_id must be immutable");
    assert_eq!(
        mutate_err
            .downcast_ref::<StudioError>()
            .map(|error| error.code),
        Some(StudioErrorCode::Conflict)
    );

    // Attachment staged on a workspace-scoped draft is readable via read_session_draft_attachment.
    let file_a = temp.path().join("scoped.txt");
    std::fs::write(&file_a, b"workspace-a-payload")?;
    let draft_a = runtime
        .add_session_draft_attachments(
            draft_a.identity.thread_id.clone(),
            draft_a.revision,
            "stage-workspace-a".into(),
            vec![crate::ComposerAttachmentSource::LocalFile {
                path: file_a,
                security_bookmark: None,
            }],
        )
        .await?;
    let attachment_id = draft_a.attachments[0].id.clone();
    let bytes = runtime
        .sessions()
        .read_session_draft_attachment(draft_a.identity.thread_id.clone(), attachment_id)
        .await?;
    assert_eq!(bytes, b"workspace-a-payload");

    // Simulate a legacy global studio scope holding an editable draft bound to project_b,
    // restart runtime, and verify startup migrates it into workspace:<project_b> scope.
    let paths = runtime.store.product().paths().clone();
    let legacy_draft = runtime.sessions().get_or_create_session_draft().await?;
    let legacy_draft = runtime
        .sessions()
        .save_session_draft(
            legacy_draft.identity.thread_id,
            legacy_draft.revision,
            SessionDraftContent {
                workspace_id: Some(project_b.id.clone()),
                text: "legacy global draft for B".into(),
                ..Default::default()
            },
        )
        .await?;
    runtime.shutdown_runtime().await?;

    // Confirm legacy file exists before restart, and workspace_b scope does not yet exist.
    assert!(paths.draft_scope_file()?.is_file());
    assert!(
        !paths
            .draft_scope_file_for_workspace(Some(&project_b.id))?
            .is_file()
    );

    let restarted = StudioRuntime::initialize(options(&home)).await?;
    assert!(read_draft_scope(&paths)?.is_none());
    let migrated = restarted
        .sessions()
        .get_or_create_session_draft_for_workspace(Some(project_b.id.clone()))
        .await?;
    assert_eq!(migrated.identity, legacy_draft.identity);
    assert_eq!(migrated.content.text, "legacy global draft for B");
    assert_eq!(
        migrated.content.workspace_id.as_deref(),
        Some(project_b.id.as_str())
    );
    // Project A's draft remains isolated and intact.
    let still_a = restarted
        .sessions()
        .get_or_create_session_draft_for_workspace(Some(project_a.id.clone()))
        .await?;
    assert_eq!(still_a.identity, draft_a.identity);
    assert_eq!(still_a.attachments.len(), 1);
    restarted.shutdown_runtime().await?;
    Ok(())
}
