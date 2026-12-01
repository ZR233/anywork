use any_agent::{
    context::OpaquePayload,
    tool::{
        ToolOutput,
        opaque::{CallContext, ToolError},
    },
};
use pl_agent_tool::{Tool, typed::TypedTool};
use pl_tool::{
    binding::prepare_native_tool,
    file::WriteFileInput,
    workspace::{AgentWorkspace, ToolWorkspace, WorkspaceMutability},
    workspace_file::*,
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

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
async fn call<T>(tool: T, input: Value) -> Result<ToolOutput, ToolError>
where
    T: TypedTool<
            Context = pl_tool::invocation::WorkspaceInvocation,
            Output = ToolOutput,
            Error = ToolError,
        >,
{
    prepare_native_tool::<T>()
        .unwrap()
        .attach(tool)
        .execute(
            OpaquePayload::new("application/json", 1, input.to_string()).unwrap(),
            context(),
        )
        .await
}
async fn mutation(
    kind: WorkspaceMutationKind,
    workspace: ToolWorkspace,
    input: Value,
) -> Result<ToolOutput, ToolError> {
    let backend = Arc::new(
        ExecutorWorkspaceFileBackend::confined(workspace.clone())
            .await
            .map_err(ToolError::new)?,
    );
    WorkspaceMutationTool::new(kind, kind.definition(), backend, workspace)
        .execute(
            OpaquePayload::new("application/json", 1, input.to_string()).unwrap(),
            context(),
        )
        .await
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
async fn production_bindings_keep_file_outputs_and_write_modes() {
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
    let create = mutation(
        WorkspaceMutationKind::CreateDirectory,
        workspace.clone(),
        json!({"path":"nested"}),
    )
    .await
    .unwrap();
    assert_eq!(create.data().unwrap(), "Created directory nested");

    let input = json!({"path":"nested/a","content":"中文\n","mode":"create"});
    let written = call(
        ThreadWriteFileTool::new(backend.clone(), workspace.clone()),
        input.clone(),
    )
    .await
    .unwrap();

    assert_eq!(
        written.data().unwrap().clone(),
        json!({"path":"nested/a","mode":"create","bytesWritten":7})
    );
    assert!(
        call(
            ThreadWriteFileTool::new(backend.clone(), workspace.clone()),
            input
        )
        .await
        .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("nested/a")).unwrap(),
        "中文\n"
    );
    call(
        ThreadWriteFileTool::new(backend.clone(), workspace.clone()),
        json!({"path":"nested/a","content":"!","mode":"append"}),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("nested/a")).unwrap(),
        "中文\n!"
    );
    call(
        ThreadWriteFileTool::new(backend.clone(), workspace.clone()),
        json!({"path":"nested/a","content":"replacement","mode":"overwrite"}),
    )
    .await
    .unwrap();
    let stat = call(
        ThreadStatPathTool::new(backend.clone()),
        json!({"path":"nested/a"}),
    )
    .await
    .unwrap();

    let value: Value = stat.data().unwrap().clone();
    assert_eq!(value["type"], "file");
    assert_eq!(value["len"], 11);
    let absent = call(
        ThreadStatPathTool::new(backend.clone()),
        json!({"path":"absent"}),
    )
    .await
    .unwrap();
    assert_eq!(
        absent.data().unwrap().clone(),
        json!({"path":"absent","exists":false})
    );
    let copied = mutation(
        WorkspaceMutationKind::Copy,
        workspace.clone(),
        json!({"from":"nested/a","to":"nested/b","collision":"failIfExists"}),
    )
    .await
    .unwrap();
    assert_eq!(copied.data().unwrap(), "Copied nested/a to nested/b");
    let moved = mutation(
        WorkspaceMutationKind::Move,
        workspace.clone(),
        json!({"from":"nested/b","to":"nested/c","collision":"failIfExists"}),
    )
    .await
    .unwrap();
    assert_eq!(moved.data().unwrap(), "Moved nested/b to nested/c");
    let deleted = mutation(
        WorkspaceMutationKind::Delete,
        workspace.clone(),
        json!({"path":"nested/c","mode":"file"}),
    )
    .await
    .unwrap();
    assert_eq!(deleted.data().unwrap(), "Deleted nested/c");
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
        let mut granted = context();
        granted.grant = granted
            .grant
            .with_capability(pl_tool::approval::HOST_WORKSPACE_ACCESS);
        let error = TypedTool::execute(
            &ThreadWriteFileTool::new(backend.clone(), workspace.clone()),
            WriteFileInput {
                path: destination.clone(),
                content: "denied".into(),
                mode: pl_tool_filesystem::WriteMode::Create,
            },
            granted,
        )
        .await
        .unwrap_err();
        assert!(error.source.is::<pl_protocol::PureError>());
        let physical = root.path().join(&destination);
        assert!(!physical.exists());
        assert!(
            mutation(
                WorkspaceMutationKind::CreateDirectory,
                workspace.clone(),
                json!({"path":destination})
            )
            .await
            .is_err()
        );
        assert!(!physical.exists());
    }
    let readonly = ToolWorkspace::new(AgentWorkspace::confined(
        root.path(),
        WorkspaceMutability::ReadOnly,
    ));
    assert!(
        mutation(
            WorkspaceMutationKind::CreateDirectory,
            readonly.clone(),
            json!({"path":"no"})
        )
        .await
        .is_err()
    );
    assert!(
        call(
            ThreadWriteFileTool::new(backend.clone(), readonly),
            json!({"path":"allowed/a","content":"no","mode":"create"})
        )
        .await
        .is_err()
    );
    let host_workspace = ToolWorkspace::new(AgentWorkspace::local(root.path()));
    let host_backend = Arc::new(
        ExecutorWorkspaceFileBackend::confined(host_workspace.clone())
            .await
            .unwrap(),
    );
    let target = outside
        .path()
        .join("granted")
        .to_string_lossy()
        .into_owned();
    let write = ThreadWriteFileTool::new(host_backend, host_workspace);
    assert!(
        call(
            ThreadWriteFileTool::new(backend, workspace),
            json!({"path":target,"content":"no","mode":"create"})
        )
        .await
        .is_err()
    );
    let input = || WriteFileInput {
        path: target.clone(),
        content: "approved".into(),
        mode: pl_tool_filesystem::WriteMode::Create,
    };
    assert!(
        TypedTool::execute(&write, input(), context())
            .await
            .is_err()
    );
    let mut granted = context();
    granted.grant = granted
        .grant
        .with_capability(pl_tool::approval::HOST_WORKSPACE_ACCESS);
    TypedTool::execute(&write, input(), granted).await.unwrap();
    assert_eq!(std::fs::read_to_string(target).unwrap(), "approved");
}

#[cfg(unix)]
#[tokio::test]
async fn every_local_adapter_rejects_symlink_traversal() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("keep"), b"untouched").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();
    std::fs::write(root.path().join("source"), b"source").unwrap();
    let workspace = ToolWorkspace::new(AgentWorkspace::confined(
        root.path(),
        WorkspaceMutability::ReadWrite,
    ));
    let backend = Arc::new(
        ExecutorWorkspaceFileBackend::confined(workspace.clone())
            .await
            .unwrap(),
    );
    assert!(
        call(
            ThreadStatPathTool::new(backend.clone()),
            json!({"path":"link/keep"})
        )
        .await
        .is_err()
    );
    assert!(
        call(
            ThreadWriteFileTool::new(backend.clone(), workspace.clone()),
            json!({"path":"link/keep","content":"no","mode":"overwrite"})
        )
        .await
        .is_err()
    );
    assert!(
        mutation(
            WorkspaceMutationKind::CreateDirectory,
            workspace.clone(),
            json!({"path":"link/new"})
        )
        .await
        .is_err()
    );
    assert!(
        mutation(
            WorkspaceMutationKind::Delete,
            workspace.clone(),
            json!({"path":"link","mode":"recursiveDirectory"})
        )
        .await
        .is_err()
    );
    assert!(
        mutation(
            WorkspaceMutationKind::Copy,
            workspace.clone(),
            json!({"from":"source","to":"link/keep","collision":"overwrite"})
        )
        .await
        .is_err()
    );
    assert!(
        mutation(
            WorkspaceMutationKind::Move,
            workspace.clone(),
            json!({"from":"link/keep","to":"moved","collision":"overwrite"})
        )
        .await
        .is_err()
    );
    assert!(patch(&backend, workspace).execute(OpaquePayload::text("*** Begin Patch\n*** Update File: link/keep\n@@\n-untouched\n+no\n*** End Patch"), context()).await.is_err());
    assert_eq!(
        std::fs::read(outside.path().join("keep")).unwrap(),
        b"untouched"
    );
    assert!(!outside.path().join("new").exists());
}

#[derive(Debug)]
struct GrantProbe {
    inner: ExecutorWorkspaceFileBackend,
    grants: Arc<AtomicUsize>,
}
impl WorkspaceFileBackend for GrantProbe {
    fn for_grant(&self, _: &any_agent::tool::execution_policy::ExecutionGrant) -> Option<Self> {
        self.grants.fetch_add(1, Ordering::SeqCst);
        None
    }
    async fn default_cwd(&self) -> pl_protocol::Result<String> {
        self.inner.default_cwd().await
    }
    async fn stat_optional(
        &self,
        request: WorkspaceFileStatRequest,
    ) -> pl_protocol::Result<Option<WorkspaceFileStat>> {
        self.inner.stat_optional(request).await
    }
    async fn read_text(&self, request: WorkspaceFileReadRequest) -> pl_protocol::Result<String> {
        self.inner.read_text(request).await
    }
    async fn read_bytes(
        &self,
        request: WorkspaceFileReadBytesRequest,
    ) -> pl_protocol::Result<Vec<u8>> {
        self.inner.read_bytes(request).await
    }
    async fn write_text(&self, request: WorkspaceFileWriteRequest) -> pl_protocol::Result<()> {
        self.inner.write_text(request).await
    }
    async fn remove_file(&self, request: WorkspaceFileRemoveRequest) -> pl_protocol::Result<()> {
        self.inner.remove_file(request).await
    }
    async fn create_directory(&self, path: String, cwd: Option<String>) -> pl_protocol::Result<()> {
        self.inner.create_directory(path, cwd).await
    }
}

#[tokio::test]
async fn patch_and_write_cancel_while_waiting_for_the_workspace_lock() {
    let root = tempfile::tempdir().unwrap();
    let workspace = ToolWorkspace::new(AgentWorkspace::confined(
        root.path(),
        WorkspaceMutability::ReadWrite,
    ));
    let grants = Arc::new(AtomicUsize::new(0));
    let backend = Arc::new(GrantProbe {
        inner: ExecutorWorkspaceFileBackend::confined(workspace.clone())
            .await
            .unwrap(),
        grants: grants.clone(),
    });
    let tool = patch(&backend.inner, workspace.clone());
    let lock = workspace.write_lock().await;
    let ctx = context();
    let cancellation = ctx.cancellation.clone();
    let mut future = Box::pin(tool.execute(
        OpaquePayload::text("*** Begin Patch\n*** Add File: no\n+no\n*** End Patch"),
        ctx,
    ));
    assert!(futures::poll!(future.as_mut()).is_pending());
    assert_eq!(grants.load(Ordering::SeqCst), 0);
    cancellation.cancel();
    assert!(
        future
            .await
            .unwrap_err()
            .source
            .is::<any_agent::thread::ThreadError>()
    );
    assert_eq!(grants.load(Ordering::SeqCst), 0);
    assert!(!root.path().join("no").exists());
    drop(lock);
    tool.execute(
        OpaquePayload::text("*** Begin Patch\n*** Add File: yes\n+yes\n*** End Patch"),
        context(),
    )
    .await
    .unwrap();
    assert_eq!(grants.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read(root.path().join("yes")).unwrap(), b"yes\n");

    let lock = workspace.write_lock().await;
    let write = ThreadWriteFileTool::new(backend, workspace.clone());
    let ctx = context();
    let cancellation = ctx.cancellation.clone();
    let mut future = Box::pin(TypedTool::execute(
        &write,
        WriteFileInput {
            path: "cancelled".into(),
            content: "no".into(),
            mode: pl_tool_filesystem::WriteMode::Create,
        },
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
    assert_eq!(grants.load(Ordering::SeqCst), 0);
    assert!(!root.path().join("cancelled").exists());
    drop(lock);
    TypedTool::execute(
        &write,
        WriteFileInput {
            path: "written".into(),
            content: "yes".into(),
            mode: pl_tool_filesystem::WriteMode::Create,
        },
        context(),
    )
    .await
    .unwrap();
    assert_eq!(grants.load(Ordering::SeqCst), 1);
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
