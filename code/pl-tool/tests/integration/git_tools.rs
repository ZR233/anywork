use any_agent::{context::OpaquePayload, tool::opaque::CallContext};
use pl_agent_tool::Tool;
use pl_tool::{
    command::WorkspaceExecutionBinding,
    git::{GitTool, GitToolKind},
};
use std::sync::Arc;
fn context() -> pl_tool::invocation::WorkspaceInvocation {
    CallContext {
        thread_id: "git-binding".into(),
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

fn input(raw: &str) -> OpaquePayload {
    OpaquePayload::new("application/json", 1, raw).unwrap()
}

#[tokio::test]
async fn ordinary_directory_is_bound_before_init_and_unknown_arguments_cannot_write() {
    let temp = tempfile::tempdir().unwrap();
    let binding = WorkspaceExecutionBinding::new(
        pl_remote_helper::Executor::local().unwrap(),
        temp.path().to_str().unwrap(),
    )
    .unwrap();
    let tool = |kind: GitToolKind| GitTool::new(kind, binding.clone(), kind.definition());
    let init = tool(GitToolKind::Init);
    let cancelled = context();
    cancelled.cancellation.cancel();
    assert!(init.execute(input("{}"), cancelled).await.is_err());
    assert!(
        init.execute(input(r#"{"cwd":"/tmp"}"#), context())
            .await
            .is_err()
    );
    assert!(!temp.path().join(".git").exists());
    init.execute(input("{}"), context()).await.unwrap();
    std::fs::write(temp.path().join("file"), "hello").unwrap();
    tool(GitToolKind::Add)
        .execute(input(r#"{"pathspec":["file"]}"#), context())
        .await
        .unwrap();
    let diff = tool(GitToolKind::Diff)
        .execute(input(r#"{"staged":true}"#), context())
        .await
        .unwrap();
    assert!(
        diff.data().unwrap()["diff"]
            .as_str()
            .unwrap()
            .contains("+hello")
    );
    tool(GitToolKind::Reset)
        .execute(input(r#"{"pathspec":["file"]}"#), context())
        .await
        .unwrap();
    let status = tool(GitToolKind::Status)
        .execute(input("{}"), context())
        .await
        .unwrap();
    assert_eq!(status.data().unwrap()["files"][0]["status"][0], "WT_NEW");
}
