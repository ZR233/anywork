//! Product activation follows saved ancestry and shares the single Thread assembler.
#[cfg(test)]
use super::super::StudioRuntime;
use anyhow::Result;

#[cfg(test)]
impl StudioRuntime {
    /// 激活或恢复 canonical Thread owner；真实实现属于窄交互所有者，Runtime 只组合它。
    pub(in crate::studio) async fn ensure_thread_owner(
        &self,
        id: &str,
    ) -> Result<any_agent::thread::AgentHost> {
        self.sessions().ensure_thread_owner(id).await
    }
}

/// The host adapter contains physical Native construction only and connects existing
/// observation/recovery publishers to Session's activation decisions.
pub(in crate::studio::runtime) struct NativeActivationAdapter {
    pub(in crate::studio::runtime) runtime_state: crate::studio::StudioRuntimeState,
    pub(in crate::studio::runtime) factory: crate::studio::thread_factory::StudioThreadFactory,
    pub(in crate::studio::runtime) recovery: std::sync::Arc<super::WorkspaceRecovery>,
    pub(in crate::studio::runtime) observations:
        crate::session::native_delivery::ThreadObservations,
}

impl pl_studio_session::session_service::NativeSessionHost<crate::session::SessionRuntime>
    for NativeActivationAdapter
{
    fn runtime_is_ready(&self) -> bool {
        self.runtime_state.snapshot().state.is_ready()
    }

    fn prepare_input_model<'a>(
        &'a self,
        generation: &'a crate::session::SessionRuntime,
        id: &'a str,
        thread: &'a any_agent::thread::AgentHost,
    ) -> futures::future::BoxFuture<'a, Result<pl_model::config::ResolvedModelRoute>> {
        Box::pin(generation.prepare_native_input(id, thread))
    }

    fn activate(
        &self,
        generation: crate::session::SessionRuntime,
        identity: crate::session::ThreadActivation,
    ) -> futures::future::BoxFuture<
        '_,
        Result<any_agent::thread::AgentHost, crate::session::ThreadAssemblyError>,
    > {
        Box::pin(async move { generation.activate(identity, self.factory.clone()).await })
    }

    fn report_workspace_failure<'a>(
        &'a self,
        record: crate::Thread,
        failure: &'a anyhow::Error,
    ) -> futures::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            if crate::studio::thread_factory::is_workspace_preparation_failure(failure) {
                self.recovery
                    .publish_session_workspace_issue(&record, failure)
                    .await;
            }
        })
    }

    fn reconcile_saved_children<'a>(
        &'a self,
        root: &'a str,
    ) -> futures::future::BoxFuture<'a, Result<()>> {
        Box::pin(self.observations.reconcile_children(root))
    }
}

#[cfg(test)]
mod future_sizes {
    use super::*;
    use crate::session::ThreadActivation;

    fn check<Input, F: std::future::Future + Send>(name: &str, _: impl FnOnce(Input) -> F) {
        let bytes = std::mem::size_of::<F>();
        eprintln!("{name}: {bytes} bytes");
        assert!(
            bytes <= 16 * 1024,
            "{name} has {bytes} bytes of inline state"
        );
    }

    #[test]
    fn activation_futures_remain_bounded() {
        check("directory lookup", |runtime: &'static StudioRuntime| {
            runtime.read_owned_thread("size")
        });
        check(
            "first input admission",
            |(runtime, request): (&'static StudioRuntime, crate::StudioSubmitPromptRequest)| {
                runtime.sessions().submit_prompt(request)
            },
        );
        check(
            "workspace failure",
            |(runtime, thread, error): (
                &'static StudioRuntime,
                &'static crate::Thread,
                &'static anyhow::Error,
            )| {
                runtime
                    .workspaces
                    .workspace_recovery
                    .publish_session_workspace_issue(thread, error)
            },
        );
        check(
            "workspace preflight",
            |(runtime, thread): (&'static StudioRuntime, &'static crate::Thread)| {
                runtime.verify_thread_execution_preparation(thread, None)
            },
        );
        check(
            "workspace verification",
            |(runtime, thread): (&'static StudioRuntime, &'static crate::Thread)| {
                runtime
                    .session_commands
                    .thread_factory
                    .verify_execution_workspace(
                        thread,
                        None,
                        crate::studio::thread_factory::ExecutionWorkspaceCheck::Prepare,
                    )
            },
        );
        check(
            "assembler activation",
            |(session, runtime): (
                &'static crate::session::SessionRuntime,
                &'static StudioRuntime,
            )| {
                session.activate(
                    ThreadActivation::native_test("size", None),
                    runtime.session_commands.thread_factory.clone(),
                )
            },
        );
        check("cold children", |runtime: &'static StudioRuntime| {
            runtime.thread_observations.reconcile_children("size")
        });
        check(
            "residency enforcement",
            |runtime: &'static StudioRuntime| runtime.sessions().enforce_residency_limit(),
        );
        // This continuation also contributes to the real default-stack session-tool flow's
        // inline layout. Bound its admission state, not just the activation waiter above.
        check(
            "interaction continuation",
            |runtime: &'static StudioRuntime| {
                runtime.resolve_interaction(
                    "size".into(),
                    "size".into(),
                    0,
                    "size".into(),
                    crate::InteractionResolution::UserInput(crate::UserInputResolution {
                        answers: Default::default(),
                    }),
                )
            },
        );
        // These commands wait for lifecycle admission while retaining their real workers.
        // The worker belongs on the heap before that wait, not inside each caller's future.
        check("thread archive", |runtime: &'static StudioRuntime| {
            runtime.archive_thread("size".into(), "size".into())
        });
        check("workspace archive", |runtime: &'static StudioRuntime| {
            runtime.archive_project("size")
        });
    }
}
