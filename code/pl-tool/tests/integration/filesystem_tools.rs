use any_agent::{context::OpaquePayload, tool::opaque::CallContext};
use pl_agent_tool::Tool;
use pl_tool::{
    workspace::{AgentWorkspace, ToolWorkspace, WorkspaceMutability},
    workspace_file::*,
};
use serde_json::{Value, json};
use std::sync::Arc;

fn context() -> pl_tool::invocation::WorkspaceInvocation {
    CallContext {
        thread_id: "files".into(),
        turn_id: "turn".into(),
        call_id: "call".into(),
        cancellation: Default::default(),
        extensions: Default::default(),
        catalog: Arc::from([]),
        extension_sequence: 0,
        grant: Default::default(),
        context: Default::default(),
        history_fence: 0,
        model_projection: None,
        tasks: None,
    }
    .into()
}
fn patch(
    backend: &ExecutorWorkspaceFileBackend,
    workspace: ToolWorkspace,
) -> ThreadWorkspaceFileTool {
    use pl_tool::execution_domain::{ExecutionDomainLease, ThreadExecutionDomains};
    let domains = ThreadExecutionDomains::single(
        workspace,
        ExecutionDomainLease::new(backend.binding(), "local", None),
        "Workspace",
        None,
    );
    ThreadWorkspaceFileTool::new(
        Arc::new(domains),
        WorkspaceFileToolKind::ApplyPatch.definition(),
    )
}

#[tokio::test]
async fn production_bindings_keep_patch_outputs_and_partial_failures() {
    let root = tempfile::tempdir().unwrap();
    let workspace = ToolWorkspace::new(AgentWorkspace::confined(
        root.path(),
        WorkspaceMutability::ReadWrite,
    ));
    let backend = Arc::new(
        ExecutorWorkspaceFileBackend::confined(workspace.clone())
            .await
            .unwrap(),
    );
    backend
        .create_directory("nested".into(), None)
        .await
        .unwrap();
    backend
        .write_text(WorkspaceFileWriteRequest {
            path: "nested/a".into(),
            cwd: None,
            mode: pl_tool::workspace::WriteMode::Create,
            content: "replacement".into(),
        })
        .await
        .unwrap();
    let patched = patch(&backend, workspace.clone()).execute(
        OpaquePayload::text("*** Begin Patch\n*** Update File: nested/a\n@@\n-replacement\n+patched\n*** End Patch"),
        context(),
    ).await.unwrap();

    let mut output: Value = patched.data().unwrap().clone();
    assert_eq!(
        output["execution"],
        patched.result().details().unwrap()["execution"]
    );
    assert_eq!(output["execution"]["domain"], "workspace");
    output.as_object_mut().unwrap().remove("execution");
    assert_eq!(
        output,
        json!({
            "cwd":".", "added":[], "updated":["nested/a"], "deleted":[], "moved":[],
            "changedFiles":["nested/a"], "stdout":"apply_patch completed", "stderr":"",
            "summary":"Success. Updated the following files:\nM nested/a\n"
        })
    );
    let error = patch(&backend, workspace).execute(OpaquePayload::text(
        "*** Begin Patch\n*** Add File: applied\n+kept\n*** Update File: nested/a\n@@\n-not present\n+bad\n*** End Patch"
    ), context()).await.unwrap_err();
    let source = error
        .source
        .downcast_ref::<pl_patch::PatchFailure>()
        .unwrap();
    assert_eq!(
        source.applied_changes,
        vec![pl_patch::PatchChange::Add {
            path: "applied".into()
        }]
    );
    assert_eq!(
        error.observed_output().unwrap().data().unwrap()["applied_changes"],
        json!([{"Add":{"path":"applied"}}])
    );
    assert!(
        source
            .to_string()
            .contains("Changes applied before failure:\nA applied")
    );
    assert!(
        source
            .to_string()
            .contains("Recovery: read the target file again")
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("applied")).unwrap(),
        "kept\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("nested/a")).unwrap(),
        "patched\n"
    );
}

#[tokio::test]
async fn host_policy_and_grants_do_not_expand_confined_paths() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let workspace = ToolWorkspace::new(
        AgentWorkspace::confined(root.path(), WorkspaceMutability::ReadWrite)
            .with_writable_paths(Some(vec![root.path().join("allowed")])),
    );
    let backend = Arc::new(
        ExecutorWorkspaceFileBackend::confined(workspace.clone())
            .await
            .unwrap(),
    );
    for destination in [
        "denied/a".to_string(),
        outside
            .path()
            .join("outside")
            .to_string_lossy()
            .into_owned(),
    ] {
        let error = patch(&backend, workspace.clone())
            .execute(
                OpaquePayload::text(format!(
                    "*** Begin Patch\n*** Add File: {destination}\n+denied\n*** End Patch"
                )),
                context(),
            )
            .await
            .unwrap_err();
        assert!(error.source.is::<pl_patch::PatchFailure>());
        assert!(!root.path().join(&destination).exists());
    }
    let readonly = ToolWorkspace::new(AgentWorkspace::confined(
        root.path(),
        WorkspaceMutability::ReadOnly,
    ));
    assert!(
        patch(&backend, readonly)
            .execute(
                OpaquePayload::text("*** Begin Patch\n*** Add File: allowed/a\n+no\n*** End Patch"),
                context(),
            )
            .await
            .is_err()
    );
    let target = outside
        .path()
        .join("granted")
        .to_string_lossy()
        .into_owned();
    assert!(
        patch(&backend, workspace)
            .execute(
                OpaquePayload::text(format!(
                    "*** Begin Patch\n*** Add File: {target}\n+no\n*** End Patch"
                )),
                context(),
            )
            .await
            .is_err()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn every_local_adapter_rejects_symlink_traversal() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("keep"), b"untouched").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();
    let workspace = ToolWorkspace::new(AgentWorkspace::confined(
        root.path(),
        WorkspaceMutability::ReadWrite,
    ));
    let backend = Arc::new(
        ExecutorWorkspaceFileBackend::confined(workspace.clone())
            .await
            .unwrap(),
    );
    assert!(patch(&backend, workspace).execute(OpaquePayload::text("*** Begin Patch\n*** Update File: link/keep\n@@\n-untouched\n+no\n*** End Patch"), context()).await.is_err());
    assert_eq!(
        std::fs::read(outside.path().join("keep")).unwrap(),
        b"untouched"
    );
}

#[tokio::test]
async fn patch_cancels_while_waiting_for_the_workspace_lock() {
    let root = tempfile::tempdir().unwrap();
    let workspace = ToolWorkspace::new(AgentWorkspace::confined(
        root.path(),
        WorkspaceMutability::ReadWrite,
    ));
    let backend = Arc::new(
        ExecutorWorkspaceFileBackend::confined(workspace.clone())
            .await
            .unwrap(),
    );
    let tool = patch(&backend, workspace.clone());
    let lock = workspace.write_lock().await;
    let ctx = context();
    let cancellation = ctx.cancellation.clone();
    let mut future = Box::pin(tool.execute(
        OpaquePayload::text("*** Begin Patch\n*** Add File: no\n+no\n*** End Patch"),
        ctx,
    ));
    assert!(futures::poll!(future.as_mut()).is_pending());
    cancellation.cancel();
    assert!(
        future
            .await
            .unwrap_err()
            .source
            .is::<any_agent::thread::ThreadError>()
    );
    assert!(!root.path().join("no").exists());
    drop(lock);
    tool.execute(
        OpaquePayload::text("*** Begin Patch\n*** Add File: yes\n+yes\n*** End Patch"),
        context(),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(root.path().join("yes")).unwrap(), b"yes\n");
}

#[tokio::test]
async fn patch_waiting_for_the_write_lock_rechecks_the_frozen_authority() -> anyhow::Result<()> {
    use any_agent::tool::opaque::ToolAuthorization;
    use pl_tool::execution_domain::{ExecutionDomainLease, ThreadExecutionDomains};

    let root = tempfile::tempdir()?;
    let backend = ExecutorWorkspaceFileBackend::local(root.path().to_owned(), false).await?;
    let authority = ToolAuthorization::unique();
    let domains: ThreadExecutionDomains = ThreadExecutionDomains::single(
        ToolWorkspace::new(AgentWorkspace::local(root.path())),
        ExecutionDomainLease::new(backend.binding(), "local", None)
            .with_authorization(authority.clone()),
        "Workspace",
        None,
    );
    let guard = domains.workspace().write_lock().await;
    let tool = ThreadWorkspaceFileTool::new(
        Arc::new(domains),
        WorkspaceFileToolKind::ApplyPatch.definition(),
    );
    let mut pending = Box::pin(tool.execute(
        OpaquePayload::text("*** Begin Patch\n*** Add File: forbidden\n+no\n*** End Patch"),
        context(),
    ));
    assert!(futures::poll!(pending.as_mut()).is_pending());
    authority.revoke();
    drop(guard);
    let error = pending.await.unwrap_err();
    let data = error.observed_output().unwrap().data().unwrap();
    assert_eq!(data["code"], "apply_patch.target_unavailable");
    assert_eq!(data["execution"]["domain"], "workspace");
    assert_eq!(data["execution"]["cwd"], backend.canonical_path());
    assert_eq!(data["applied_changes"], json!([]));
    assert_eq!(data["changes_may_be_incomplete"], false);
    assert!(!root.path().join("forbidden").exists());
    Ok(())
}

#[tokio::test]
async fn restricted_patches_check_all_hunks_and_move_endpoints_before_writing() -> anyhow::Result<()>
{
    use pl_tool::execution_domain::{
        ExecutionDomainId, ExecutionDomainLease, ExecutionDomainStatus, ThreadExecutionDomains,
    };
    use pl_tool::workspace::{SessionFiles, prepare_session_files};

    let parent = tempfile::tempdir()?;
    let root = parent.path().join("workspace");
    let host = parent.path().join("host");
    for path in [&root, &host] {
        std::fs::create_dir_all(path.join("allowed"))?;
        std::fs::create_dir_all(path.join("denied"))?;
        std::fs::write(path.join("allowed/source"), "old\n")?;
        std::fs::write(path.join("denied/source"), "old\n")?;
    }
    let outside = parent.path().join("outside.txt");
    std::fs::write(&outside, "outside\n")?;
    let files = SessionFiles::new("restricted");
    let host_files = SessionFiles::flat("restricted");
    let backend = ExecutorWorkspaceFileBackend::local(root.clone(), false).await?;
    let host_backend = ExecutorWorkspaceFileBackend::local(host.clone(), false).await?;
    prepare_session_files(&backend, &files).await?;
    prepare_session_files(&host_backend, &host_files).await?;
    for (assignment, scratch_writable) in [
        (
            AgentWorkspace::confined(&root, WorkspaceMutability::ReadOnly),
            false,
        ),
        (AgentWorkspace::directory(&root, Some(Vec::new())), true),
        (
            AgentWorkspace::directory(&root, Some(vec![root.join("allowed")])),
            true,
        ),
    ] {
        let workspace = ToolWorkspace::new(assignment);
        let domains: ThreadExecutionDomains = ThreadExecutionDomains::single(
            workspace,
            ExecutionDomainLease::new(backend.binding(), "local", Some(files.clone())),
            "Workspace",
            None,
        )
        .with_domain(
            ExecutionDomainId::new("host")?,
            ExecutionDomainLease::new(host_backend.binding(), "local", Some(host_files.clone())),
            "Host",
            None,
            None,
        )?;
        let mut offline = domains.summaries().next().unwrap().clone();
        offline.id = ExecutionDomainId::new("offline")?;
        offline.status = ExecutionDomainStatus::Unavailable("fixture offline".into());
        let domains = domains.with_unavailable(offline)?;
        let patch = ThreadWorkspaceFileTool::new(
            Arc::new(domains),
            WorkspaceFileToolKind::ApplyPatch.definition(),
        );
        let invoke = |body: String| {
            patch.execute(
                OpaquePayload::text(format!("*** Begin Patch\n{body}\n*** End Patch")),
                context(),
            )
        };
        for touch in [files.scratch().join("ok"), files.artifacts().join("ok")] {
            let patch_result = invoke(format!("*** Add File: {}\n+ok", touch.display())).await;
            assert_eq!(patch_result.is_ok(), scratch_writable);
            assert_eq!(root.join(touch).is_file(), scratch_writable);
        }
        let host_scratch = invoke("*** Domain: host\n*** Add File: temp/ok\n+ok".into()).await;
        assert_eq!(host_scratch.is_ok(), scratch_writable);
        for text in [
            format!("*** Add File: allowed/must-stay-absent\n+created\n*** Delete File: {}", outside.display()),
            "*** Add File: allowed/must-stay-absent\n+created\n*** Delete File: ../outside.txt".into(),
            "*** Add File: allowed/must-stay-absent\n+created\n*** Update File: allowed/source\n*** Move to: denied/result\n@@\n-old\n+new".into(),
            "*** Update File: denied/source\n*** Move to: allowed/result\n@@\n-old\n+new".into(),
            format!("*** Add File: {}/capture.log\n+invalid", files.commands().display()),
            "*** Domain: host\n*** Add File: allowed/misrouted\n+invalid".into(),
            format!("*** Domain: host\n*** Add File: {}/misrouted\n+invalid", root.join("allowed").display()),
            "*** Domain: nowhere\n*** Add File: invalid\n+invalid".into(),
            "*** Domain: offline\n*** Add File: invalid\n+invalid".into(),
            "*** Add File: allowed/must-stay-absent\n+created\n*** Update File: allowed/source".into(),
        ] {
            let error = invoke(text.clone()).await.unwrap_err();
            let data = error.observed_output().unwrap().data().unwrap();
            assert_eq!(data["applied_changes"], json!([]), "{text}");
            assert_eq!(data["changes_may_be_incomplete"], false, "{text}");
        }
        assert_eq!(std::fs::read_to_string(&outside)?, "outside\n");
        assert_eq!(
            std::fs::read_to_string(root.join("allowed/source"))?,
            "old\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("denied/source"))?,
            "old\n"
        );
        for path in [
            root.join("allowed/must-stay-absent"),
            root.join("allowed/result"),
            root.join("denied/result"),
            host.join("allowed/misrouted"),
            root.join("allowed/misrouted"),
            root.join("invalid"),
        ] {
            assert!(!path.exists(), "{}", path.display());
        }
    }
    let workspace = ToolWorkspace::new(AgentWorkspace::directory(&root, None));
    patch(&backend, workspace).execute(OpaquePayload::text(
        "*** Begin Patch\n*** Update File: ../outside.txt\n@@\n-outside\n+updated\n*** End Patch",
    ), context()).await?;
    assert_eq!(std::fs::read_to_string(&outside)?, "updated\n");
    Ok(())
}
