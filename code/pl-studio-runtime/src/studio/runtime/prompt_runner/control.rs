//! Native context compaction and execution-control integration tests.

use anyhow::Result;

#[cfg(test)]
use crate::{ContinueThreadRequest, StopThreadRequest, StudioError};

use super::super::StudioRuntime;

pub(in crate::studio::runtime) use pl_studio_session::interaction_command::{
    UserThreadAction, ensure_thread_not_archived,
};

impl StudioRuntime {
    /// Explicit user reduction, serialized with prompt admission and normal context preparation.
    pub async fn compact_thread(&self, thread_id: &str) -> Result<()> {
        self.session_commands.compact_thread(thread_id).await
    }
}

impl super::super::SessionCommandOwner {
    async fn compact_thread(&self, thread_id: &str) -> Result<()> {
        self.reads.canonical().require_directory_thread(thread_id)?;
        anyhow::ensure!(!self.domain.shutdown_committed(), "Studio is shutting down");
        anyhow::ensure!(
            !self.domain.thread_is_busy(thread_id).await?,
            "Thread is busy"
        );
        let thread = self.domain.ensure_thread_owner(thread_id).await?;
        let (_, cancellation) = self.thread_factory.tool_operation(thread_id)?;
        if cancellation.is_cancelled() {
            return Err(any_agent::thread::ThreadError::Closed.into());
        }
        // Never hold `tool_operation` across `compact_context`: Owner's compaction step
        // invokes `prepare_request_target` -> `prepare_request_model` -> `stage_native_model`,
        // which acquires the same per-thread gate when staging or refreshing the model.
        thread
            .compact_context(thread.snapshot().context.revision, cancellation)
            .await?;
        thread.flush().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ThreadWorkspaceMode;
    use crate::runtime_test_support as support;
    use anyhow::{Context, ensure};
    use pl_provider_fixture::ReplyStage;

    async fn settled(
        thread: &any_agent::thread::AgentHost,
    ) -> Result<any_agent::thread::ThreadSnapshot> {
        let mut updates = thread.subscribe();
        tokio::time::timeout(support::integration_test_deadline()?, async {
            while let Some(snapshot) = updates.next().await {
                if snapshot.execution.is_none()
                    && snapshot.continuation.is_some()
                    && matches!(
                        snapshot.input_execution,
                        any_agent::thread::input::InputExecution::Paused
                    )
                {
                    return Ok(snapshot);
                }
            }
            anyhow::bail!("owner closed before the stopped execution settled")
        })
        .await
        .context("stopped execution did not settle")?
    }

    async fn evict(
        runtime: &StudioRuntime,
        session: &crate::session::SessionRuntime,
        id: &str,
    ) -> Result<()> {
        let thread = session.thread(id).context("owner before idle eviction")?;
        thread.flush().await?;
        runtime.thread_observations.synchronize(Some(id)).await?;
        let evicted = session.evict_idle(id).await?;
        let diagnostic = thread.snapshot();
        ensure!(
            evicted,
            "stopped root was not evicted: inputs={:?}, turns={:?}, tasks={:?}, interactions={:?}, permissions={:?}, inbox={:?}, consumed={}, persistence={:?}, input_execution={:?}, observed={:?}",
            diagnostic.inputs,
            diagnostic.turns,
            diagnostic.tasks,
            diagnostic.interactions,
            diagnostic.permissions,
            diagnostic.inbox,
            diagnostic.consumed_messages,
            diagnostic.persistence,
            diagnostic.input_execution,
            session
                .observed_threads()
                .iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        );
        ensure!(session.thread(id).is_none(), "root is still resident");
        Ok(())
    }

    fn reason(error: &anyhow::Error) -> Option<&str> {
        error
            .downcast_ref::<StudioError>()
            .and_then(StudioError::reason)
    }

    #[tokio::test]
    async fn live_conversation_stop_targets_the_projected_execution_after_a_completed_turn()
    -> Result<()> {
        const FIRST: &str = "complete the first turn";
        const SECOND: &str = "hold the second turn for stop";
        let first = ReplyStage::new();
        let second = ReplyStage::new();
        let env = support::Environment::new(
            vec![
                support::prompt_step(FIRST, 0, support::held_reply(&first, "first")),
                support::prompt_step(SECOND, 1, support::held_reply(&second, "second")),
            ],
            vec![],
        )
        .await?;
        let result = async {
            let id = env
                .start(ThreadWorkspaceMode::Local, FIRST)
                .await?
                .thread
                .id;
            support::reached(&first).await?;
            let feed = env.runtime.open_conversation_feed(&id, 50).await?;
            let observed = async |prompt: &str| {
                let expected_input = format!("input-{prompt}");
                tokio::time::timeout(support::integration_test_deadline()?, async {
                    loop {
                        let meta = feed.session_meta_snapshot();
                        if meta
                            .active_turn
                            .as_ref()
                            .and_then(|turn| turn.input_id.as_ref())
                            == Some(&expected_input)
                            && let Some(execution) =
                                meta.runtime.and_then(|runtime| runtime.execution)
                        {
                            return Ok::<_, anyhow::Error>(execution);
                        }
                        ensure!(
                            feed.next_event().await.is_some(),
                            "feed closed before {prompt}"
                        );
                    }
                })
                .await
                .context("waiting for the cancellable execution in the real feed")?
            };
            let original = observed(FIRST).await?;
            first.release();
            support::completed(&env, &id, FIRST).await?;
            let route = env
                .runtime
                .thread_snapshot(&id)
                .await?
                .model_route
                .context("model route")?;
            env.runtime
                .sessions()
                .submit_prompt_command(
                    id.clone(),
                    crate::SubmitPromptRequest {
                        input: crate::StudioPromptInput {
                            session_references: Vec::new(),
                            input_id: format!("input-{SECOND}"),
                            text: SECOND.to_owned(),
                            attachments: vec![],
                        },
                        expected_model_route_revision: route.revision,
                    },
                )
                .await?;
            support::reached(&second).await?;
            let current = observed(SECOND).await?;
            ensure!(
                current.id() != original.id(),
                "second run reused the stopped identity"
            );
            let stale = env
                .runtime
                .sessions()
                .stop_thread(
                    id.clone(),
                    StopThreadRequest {
                        operation_id: "stale-first-stop".into(),
                        expected_execution_id: original.id().to_owned(),
                    },
                )
                .await
                .unwrap_err();
            ensure!(reason(&stale) == Some("staleExecution"));
            let accepted = env
                .runtime
                .sessions()
                .stop_thread(
                    id.clone(),
                    StopThreadRequest {
                        operation_id: "stop-live-second".into(),
                        expected_execution_id: current.id().to_owned(),
                    },
                )
                .await?;
            ensure!(
                accepted.stopped && accepted.execution_id == current.id(),
                "the operation did not stop the observed execution"
            );
            let thread = env
                .runtime
                .require_session(&id)?
                .thread(&id)
                .context("resident thread")?;
            let stopped = settled(&thread).await?;
            ensure!(
                stopped.continuation.and_then(|point| point.reason)
                    == Some(any_agent::thread::ContinuationReason::UserStop),
                "a user stop must settle with its original reason"
            );
            feed.close().await;
            Ok(())
        }
        .await;
        first.release();
        second.release();
        env.finish(result).await
    }

    #[tokio::test]
    async fn cold_activation_refreshes_resume_token_and_live_replay_preserves_its_receipt()
    -> Result<()> {
        const PROMPT: &str = "review the project";
        const RESUME: &str = "The user has chosen to continue. Please resume the previous task from where it left off.";
        let first = ReplyStage::new();
        let second = ReplyStage::new();
        let third = ReplyStage::new();
        let env = support::Environment::new(
            vec![
                support::prompt_step(PROMPT, 0, support::held_reply(&first, "first")),
                support::prompt_step(RESUME, 1, support::held_reply(&second, "continued")),
                support::prompt_step(RESUME, 2, support::held_reply(&third, "hot-continued")),
            ],
            vec![],
        )
        .await?;
        let result = async {
            let started = env.start(ThreadWorkspaceMode::Local, PROMPT).await?;
            let id = started.thread.id;
            support::reached(&first).await?;
            let session = env.runtime.require_session(&id)?;
            let thread = session.thread(&id).context("initial owner")?;
            let snapshot = thread.snapshot();
            let execution = snapshot
                .execution
                .as_ref()
                .context("initial execution")?
                .id
                .clone();
            let route = crate::studio::model_route::route_record(&snapshot, false)?
                .context("saved route")?
                .0
                .revision;
            thread.flush().await?;
            env.runtime
                .thread_observations
                .synchronize(Some(&id))
                .await?;
            let running_request = ContinueThreadRequest {
                operation_id: "running".into(),
                expected_continuation_token: "not-yet".into(),
                expected_model_route_revision: route,
            };
            let error = env
                .runtime
                .sessions()
                .continue_thread(id.clone(), running_request)
                .await
                .unwrap_err();
            ensure!(
                reason(&error) == Some("staleContinuation"),
                "unexpected running error: {error:#}"
            );
            env.runtime
                .sessions()
                .stop_thread(
                    id.clone(),
                    StopThreadRequest {
                        operation_id: "stop-first".into(),
                        expected_execution_id: execution,
                    },
                )
                .await?;
            let stopped = settled(&thread).await?;
            first.release();
            thread.flush().await?;
            env.runtime
                .thread_observations
                .synchronize(Some(&id))
                .await?;
            let point = stopped.continuation.context("stopped continuation")?.id;
            let request = ContinueThreadRequest {
                operation_id: "continue-once".into(),
                expected_continuation_token: point,
                expected_model_route_revision: route,
            };
            let stale = ContinueThreadRequest {
                operation_id: "stale".into(),
                expected_continuation_token: "obsolete-point".into(),
                ..request.clone()
            };
            let error = env
                .runtime
                .sessions()
                .continue_thread(id.clone(), stale.clone())
                .await
                .unwrap_err();
            ensure!(
                reason(&error) == Some("staleContinuation"),
                "unexpected hot stale error: {error:#}"
            );
            let wrong_route = ContinueThreadRequest {
                operation_id: "wrong-route".into(),
                expected_model_route_revision: route + 1,
                ..request.clone()
            };
            let error = env
                .runtime
                .sessions()
                .continue_thread(id.clone(), wrong_route)
                .await
                .unwrap_err();
            ensure!(
                error.downcast_ref::<crate::ConfigRuntimeError>().is_some(),
                "unexpected route error: {error:#}"
            );
            evict(&env.runtime, &session, &id).await?;
            let error = tokio::time::timeout(
                support::integration_test_deadline()?,
                env.runtime.sessions().continue_thread(id.clone(), stale),
            )
            .await
            .context("cold stale continuation did not return")?
            .unwrap_err();
            ensure!(
                reason(&error) == Some("staleContinuation"),
                "unexpected cold stale error: {error:#}"
            );
            ensure!(
                session.thread(&id).is_none(),
                "an invalid cold token activated the owner"
            );
            let accepted = tokio::time::timeout(
                support::integration_test_deadline()?,
                env.runtime
                    .sessions()
                    .continue_thread(id.clone(), request.clone()),
            )
            .await
            .context("cold continuation did not return")??;
            support::reached(&second).await?;
            let resumed = session.thread(&id).context("resumed owner")?;
            let execution = resumed
                .snapshot()
                .execution
                .context("continued execution")?
                .id;
            let observed = env
                .runtime
                .sessions()
                .read_continuation_operation(
                    id.clone(),
                    request.operation_id.clone(),
                    request.expected_continuation_token.clone(),
                )
                .await?;
            ensure!(observed.execution_id.as_deref() == Some(execution.as_str()));
            let unrelated = ContinueThreadRequest {
                operation_id: "unrelated".into(),
                ..request.clone()
            };
            let stale_error = env
                .runtime
                .sessions()
                .continue_thread(id.clone(), unrelated)
                .await
                .unwrap_err();
            ensure!(reason(&stale_error) == Some("staleContinuation"));
            let replay = env
                .runtime
                .sessions()
                .continue_thread(id.clone(), request.clone())
                .await?;
            ensure!(replay == accepted, "repeat changed the original receipt");
            env.runtime
                .sessions()
                .stop_thread(
                    id.clone(),
                    StopThreadRequest {
                        operation_id: "stop-second".into(),
                        expected_execution_id: execution,
                    },
                )
                .await?;
            let stopped_again = settled(&resumed).await?;
            second.release();
            resumed.flush().await?;
            env.runtime
                .thread_observations
                .synchronize(Some(&id))
                .await?;
            let hot_request = ContinueThreadRequest {
                operation_id: "continue-hot".into(),
                expected_continuation_token: stopped_again
                    .continuation
                    .context("second continuation")?
                    .id,
                expected_model_route_revision: route,
            };
            env.runtime
                .sessions()
                .continue_thread(id.clone(), hot_request)
                .await?;
            support::reached(&third).await?;
            let execution = resumed.snapshot().execution.context("hot execution")?.id;
            env.runtime
                .sessions()
                .stop_thread(
                    id.clone(),
                    StopThreadRequest {
                        operation_id: "stop-third".into(),
                        expected_execution_id: execution,
                    },
                )
                .await?;
            settled(&resumed).await?;
            third.release();
            evict(&env.runtime, &session, &id).await?;
            let moved_repo = env.repo.with_file_name("temporarily-unavailable-repo");
            std::fs::rename(&env.repo, &moved_repo)
                .context("hide the workspace for cold receipt replay")?;
            let stale_read = env
                .runtime
                .sessions()
                .read_continuation_operation(
                    id.clone(),
                    request.operation_id,
                    request.expected_continuation_token,
                )
                .await
                .unwrap_err();
            ensure!(
                reason(&stale_read) == Some("staleContinuation"),
                "cold read fabricated a replay: {stale_read:#}"
            );
            std::fs::rename(&moved_repo, &env.repo)
                .context("restore the workspace after cold receipt replay")?;
            ensure!(
                session.thread(&id).is_none(),
                "read-only feedback lookup materialized a cold owner"
            );
            ensure!(
                env.root_provider.recorded().len() == 3,
                "repeat started another model request"
            );
            Ok(())
        }
        .await;
        first.release();
        second.release();
        third.release();
        env.finish(result).await
    }

    #[tokio::test]
    async fn cancelled_waiter_and_session_close_settle_cold_preparation() -> Result<()> {
        const PROMPT: &str = "prepare a stopped session";
        for close_during_preparation in [false, true] {
            let stage = ReplyStage::new();
            let env = support::Environment::new(
                vec![support::prompt_step(
                    PROMPT,
                    0,
                    support::held_reply(&stage, "initial"),
                )],
                vec![],
            )
            .await?;
            let result = async {
                let id = env.start(ThreadWorkspaceMode::Local, PROMPT).await?.thread.id;
                support::reached(&stage).await?;
                let session = env.runtime.require_session(&id)?;
                let thread = session.thread(&id).context("initial owner")?;
                let snapshot = thread.snapshot();
                let execution = snapshot.execution.as_ref().context("initial execution")?.id.clone();
                let route = crate::studio::model_route::route_record(&snapshot, false)?
                    .context("saved route")?.0.revision;
                env.runtime.sessions().stop_thread(id.clone(), StopThreadRequest {
                    operation_id: "stop-for-preparation".into(),
                    expected_execution_id: execution,
                }).await?;
                let point = settled(&thread).await?.continuation.context("continuation")?.id;
                stage.release();
                evict(&env.runtime, &session, &id).await.context("evict before cold preparation")?;
                ensure!(!session.hosts(&id), "eviction left a preparation or owner");

                // The real assembler task cannot pass this permit until the test releases it.
                // Registration is observed through the same session that owns preparation.
                let permit = session.agent_operation(&id).await;
                let runtime = env.runtime.clone();
                let requested_id = id.clone();
                let expected_point = point.clone();
                let mut caller = tokio::spawn(async move {
                    runtime.sessions().continue_thread(requested_id, ContinueThreadRequest {
                        operation_id: "cancelled-continue".into(),
                        expected_continuation_token: expected_point,
                        expected_model_route_revision: route,
                    }).await
                });
                tokio::time::timeout(support::integration_test_deadline()?, async {
                    tokio::select! {
                        () = session.wait_for_registered_activation(&id) => Ok(()),
                        result = &mut caller => anyhow::bail!("continuation returned before registration: {result:?}"),
                    }
                }).await.context("activation was not registered")??;
                ensure!(session.hosts(&id), "continuation returned before registering preparation");
                if close_during_preparation {
                    let closing_session = session.clone();
                    let (closing, observed) = tokio::sync::oneshot::channel();
                    let close = tokio::spawn(async move {
                        let completion = closing_session.close_session();
                        tokio::pin!(completion);
                        let first = futures::poll!(completion.as_mut());
                        let _ = closing.send(());
                        match first {
                            std::task::Poll::Ready(report) => report,
                            std::task::Poll::Pending => completion.await,
                        }
                    });
                    tokio::time::timeout(support::integration_test_deadline()?, observed)
                        .await.context("session close did not seal admission")??;
                    ensure!(session.phase() != crate::session::SessionPhase::Open, "session remained open");
                    drop(permit);
                    ensure!(caller.await?.is_err(), "closed session accepted a continuation");
                    let report = close.await?;
                    ensure!(report.is_empty(), "session close failed: {report:?}");
                    ensure!(session.thread(&id).is_none() && !session.hosts(&id), "closed session retained a late owner");
                    ensure!(session.ensure_agent_admission_open(&id).is_err(), "closed incarnation admitted work");
                } else {
                    caller.abort();
                    ensure!(caller.await.unwrap_err().is_cancelled(), "caller was not cancelled");
                    ensure!(session.hosts(&id), "cancellation discarded the preparation owner");
                    drop(permit);
                    let restored = tokio::time::timeout(
                        support::integration_test_deadline()?,
                        env.runtime.ensure_thread_owner(&id),
                    ).await.context("owned preparation did not finish")??;
                    ensure!(session.thread(&id).is_some_and(|current| current.same_instance(&restored)), "preparation published outside the original session");
                    ensure!(restored.snapshot().continuation.as_ref().is_some_and(|current| !current.id.is_empty() && current.id != point), "cold activation must retain owed work under a fresh token");
                    let permit = session.agent_operation(&id).await;
                    ensure!(env.runtime.validate_prompt_owner(&id, &session, &thread).is_err(), "retired incarnation was admitted");
                    env.runtime.validate_prompt_owner(&id, &session, &restored)?;
                    drop(permit);
                    ensure!(env.root_provider.recorded().len() == 1, "cancelled caller admitted model work");
                    env.runtime.archive_thread("archive-after-cancel".into(), id.clone()).await.context("archive restored owner after cancellation")?;
                    let error = env.runtime.sessions().continue_thread(id.clone(), ContinueThreadRequest {
                        operation_id: "after-archive".into(),
                        expected_continuation_token: point,
                        expected_model_route_revision: route,
                    }).await.unwrap_err();
                    ensure!(reason(&error) == Some("threadArchived"), "archived root accepted work: {error:#}");
                }
                Ok(())
            }.await;
            stage.release();
            env.finish(result).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn compact_thread_stages_stale_model_without_deadlocking() -> Result<()> {
        const PROMPT: &str = "run one turn then compact after model identity drifts";
        #[derive(Debug)]
        struct StaleModel;
        impl any_agent::model::ModelSession for StaleModel {
            async fn prepare(
                &mut self,
                _request: any_agent::model::ModelRequest,
            ) -> std::result::Result<
                any_agent::model::PreparedModelCall,
                any_agent::model::ModelError,
            > {
                unreachable!("stale model must be replaced before compaction")
            }
            async fn close(&mut self) -> std::result::Result<(), any_agent::model::ModelError> {
                Ok(())
            }
        }
        #[derive(Debug)]
        struct StaleFactory;
        impl any_agent::model::Model for StaleFactory {
            async fn open_session(
                &self,
            ) -> std::result::Result<any_agent::model::DynModelSession, any_agent::model::ModelError>
            {
                Ok(any_agent::model::DynModelSession::new(StaleModel))
            }
        }

        let compaction_prompt = format!(
            "{}\n\n请根据以上完整上下文生成压缩摘要。",
            crate::instruction::load_builtin_catalog()
                .standalone(crate::instruction::StandalonePurpose::Compaction)
        );
        let env = support::Environment::new(
            vec![
                support::prompt_step(PROMPT, 0, support::text_reply("initial answer", "resp-1")),
                // Compaction summary request runs after `replace_model` invalidates the resident
                // `model_identity`, forcing `prepare_request_model` -> `stage_native_model` to
                // acquire `tool_operation`.
                pl_provider_fixture::Step::prompt(
                    pl_provider_fixture::Protocol::ResponsesHttp,
                    compaction_prompt,
                    1,
                    support::text_reply("compacted summary", "resp-2"),
                ),
            ],
            vec![],
        )
        .await?;
        let result = async {
            let id = env
                .start(ThreadWorkspaceMode::Local, PROMPT)
                .await?
                .thread
                .id;
            support::completed(&env, &id, PROMPT).await?;
            let session = env.runtime.require_session(&id)?;
            let thread = session.thread(&id).context("resident owner")?;
            thread
                .replace_model(any_agent::model::ModelFactory::new(StaleFactory))
                .await?;
            tokio::time::timeout(
                support::integration_test_deadline()?,
                env.runtime.compact_thread(&id),
            )
            .await
            .context("compact_thread deadlocked while staging the thread model")??;
            Ok(())
        }
        .await;
        env.finish(result).await
    }
}
