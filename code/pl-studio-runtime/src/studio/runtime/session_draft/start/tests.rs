use super::*;
use crate::studio::runtime::thread_service::test_support::{configure, options, request};
use crate::studio::store::directory::{DirectoryDelta, SessionDirectoryUpsert};

#[tokio::test]
async fn deleting_the_started_session_does_not_block_opening_a_new_draft() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let draft = runtime.get_or_create_session_draft().await?;
    let draft = runtime
        .save_session_draft(
            draft.identity.thread_id,
            draft.revision,
            SessionDraftContent {
                workspace_id: Some(project.id.clone()),
                text: "first session".into(),
                backend: DraftBackend::Native {
                    route: Some(request(ThreadWorkspaceMode::Local).route),
                    service_tier: None,
                },
                ..Default::default()
            },
        )
        .await?;
    let first = DraftStartRequest {
        thread_id: draft.identity.thread_id.clone(),
        workspace_id: project.id,
        expected_revision: draft.revision,
        operation_id: "first-session-before-delete".into(),
    };
    let result = runtime.submit_session_draft(first, None).await?;
    assert!(matches!(result, DraftStartState::Settled { .. }));
    runtime
        .delete_thread(
            "remove-first-session".into(),
            draft.identity.thread_id.to_string(),
        )
        .await?
        .context("first session was deleted")?;

    let next = runtime.get_or_create_session_draft().await?;
    assert_ne!(next.identity, draft.identity);
    assert!(next.active_start.is_none());
    assert_eq!(runtime.get_or_create_session_draft().await?, next);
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
    let draft = runtime.get_or_create_session_draft().await?;
    let draft = runtime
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
    assert_eq!(runtime.get_or_create_session_draft().await?, draft);
    assert!(runtime.read_draft_start(request.clone()).await?.is_none());
    let start = DraftStart::bind(runtime.store.paths().clone(), request.clone())?;
    let root = start.begin(crate::DelegationSettings::default())?;
    start.promote(project.path.clone())?;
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
        .prepare_root_session_manifest(&request.thread_id, &session)
        .await?;
    let manifest = runtime
        .store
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
    let desktop = runtime.get_or_create_session_draft().await?;
    let request = request(ThreadWorkspaceMode::Local);
    let first = runtime
        .create_thread_command(project.id.clone(), request.clone(), None)
        .await?;
    let second = runtime
        .create_thread_command(project.id.clone(), request.clone(), None)
        .await?;
    assert_eq!(first, second);
    assert_eq!(runtime.get_or_create_session_draft().await?, desktop);
    let mut conflicting = request.clone();
    conflicting.input.text.push_str(" changed");
    assert!(
        runtime
            .create_thread_command(project.id.clone(), conflicting, None)
            .await
            .is_err()
    );
    let paths = runtime.store.paths().clone();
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
    assert_eq!(runtime.get_or_create_session_draft().await?, desktop);
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn absent_standalone_reservation_can_be_edited_and_discarded() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("studio");
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let draft = runtime.get_or_create_session_draft().await?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project = runtime.open_project(&workspace).await?;
    let draft = runtime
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
    let start = DraftStart::bind(runtime.store.paths().clone(), request.clone())?;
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
        runtime.get_or_create_session_draft().await?.active_start,
        Some(request.clone())
    );
    assert_eq!(std::fs::read(&path)?, b"unknown entry");

    std::fs::remove_file(&path)?;
    start.release_unprepared_if_frozen()?;
    assert_eq!(runtime.get_or_create_session_draft().await?, draft);
    let mut content = draft.content;
    content.text.push_str(" after changing settings");
    let next = runtime
        .save_session_draft(draft.identity.thread_id, draft.revision, content)
        .await?;
    runtime
        .discard_session_draft(next.identity.thread_id.clone(), next.revision)
        .await?;
    assert_ne!(
        runtime.get_or_create_session_draft().await?.identity,
        next.identity
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}
