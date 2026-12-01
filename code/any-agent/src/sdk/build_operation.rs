use std::{fmt::Display, future::Future};

use futures::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use tokio::{runtime::Handle, task::JoinHandle};

use super::{Agent, AgentBuildError};
use crate::{thread::ThreadError, tool::opaque::retry_abandoned_close};

/// Owns an in-flight initialization and its result independently of a wait.
///
/// Keep the operation to receive failures and their retryable cleanup handles. Dropping it
/// leaves initialization running on its Tokio runtime. The cleanup task keeps unclaimed
/// resources and retries the same failed closes with backoff until they succeed or that
/// runtime shuts down. Tracing identifies the operation and reports unsuccessful retries.
#[must_use = "wait for the build result or drop the operation to close its resources"]
pub struct AgentBuildOperation {
    task: Option<JoinHandle<BuildCompletion>>,
}

impl AgentBuildOperation {
    pub(super) fn start(
        agent_id: String,
        install: impl Future<Output = Result<Agent, AgentBuildError>> + Send + 'static,
    ) -> Self {
        let runtime = Handle::current();
        let task = tokio::spawn(async move {
            let result = install.await;
            BuildCompletion {
                cleanup: CleanupIdentity {
                    agent_id,
                    build_id: uuid::Uuid::new_v4(),
                },
                runtime,
                result: Some(result),
            }
        });
        Self { task: Some(task) }
    }

    /// Cancelling this wait leaves the operation and its result available for the next wait.
    pub async fn wait(&mut self) -> Result<Agent, AgentBuildError> {
        let task = self
            .task
            .as_mut()
            .ok_or(AgentBuildError::BuildResultTaken)?;
        let completed = task.await;
        self.task = None;
        completed?
            .result
            .take()
            .expect("build result is taken only once")
    }
}

// The join output can be dropped even after the worker succeeds. Keep the disposal rule on
// that output so a waiter withdrawing between task completion and receipt follows it as well.
struct BuildCompletion {
    cleanup: CleanupIdentity,
    runtime: Handle,
    result: Option<Result<Agent, AgentBuildError>>,
}

impl Drop for BuildCompletion {
    fn drop(&mut self) {
        let Some(result) = self.result.take() else {
            return;
        };
        let cleanup = self.cleanup.clone();
        self.runtime
            .spawn(close_unclaimed_build_resources(cleanup, result));
    }
}

#[derive(Clone)]
struct CleanupIdentity {
    agent_id: String,
    build_id: uuid::Uuid,
}

async fn close_unclaimed_build_resources(
    cleanup: CleanupIdentity,
    result: Result<Agent, AgentBuildError>,
) {
    let mut error = match result {
        Ok(agent) => {
            retry_close(&cleanup, "agent", agent, |agent| Box::pin(agent.close())).await;
            return;
        }
        Err(error) => error,
    };
    let mut closes = FuturesUnordered::<BoxFuture<'_, ()>>::new();
    loop {
        error = match error {
            AgentBuildError::Cleanup {
                agent,
                initialization,
                ..
            } => {
                closes.push(Box::pin(retry_close(&cleanup, "agent", *agent, |agent| {
                    Box::pin(agent.close())
                })));
                AgentBuildError::Owner(*initialization)
            }
            AgentBuildError::ToolCleanup {
                cleanup: tools,
                initialization,
            } => {
                closes.push(Box::pin(retry_close(
                    &cleanup,
                    "tool registrations",
                    *tools,
                    |tools| Box::pin(tools.retry_close()),
                )));
                *initialization
            }
            AgentBuildError::UnregisteredToolCleanup {
                failures,
                initialization,
            } => {
                for tool in failures {
                    closes.push(Box::pin(retry_close(
                        &cleanup,
                        "unregistered tool",
                        tool,
                        |tool| Box::pin(tool.retry_close()),
                    )));
                }
                *initialization
            }
            AgentBuildError::Owner(ThreadError::RejectedTools(tools)) => {
                closes.push(Box::pin(retry_close(
                    &cleanup,
                    "untransferred candidates",
                    *tools,
                    |tools| Box::pin(tools.retry_close()),
                )));
                break;
            }
            _ => break,
        };
    }
    while closes.next().await.is_some() {}
}

async fn retry_close<T: Send, E: Display + Send>(
    cleanup: &CleanupIdentity,
    resource: &'static str,
    mut owner: T,
    close: impl for<'a> FnMut(&'a mut T) -> BoxFuture<'a, Result<(), E>> + Send,
) {
    let resource = format!(
        "build {} for agent {} ({resource})",
        cleanup.build_id, cleanup.agent_id
    );
    retry_abandoned_close(&resource, &mut owner, close).await;
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::{
        binding::{ToolCallPolicy, TypedTool, prepare_registration, prepare_tool},
        tool::opaque::{Registration, RuntimeTool, close_rejected},
    };

    #[tokio::test]
    async fn waiter_can_withdraw_before_bounded_candidate_transfer() {
        struct Candidate(Arc<AtomicUsize>);
        impl TypedTool for Candidate {
            const NAME: &'static str = "sdk_candidate";
            const DESCRIPTION: &'static str = "Build candidate";
            type Args = std::collections::BTreeMap<String, serde_json::Value>;
            type Context = ();
            type Output = ();
            type Error = std::io::Error;

            async fn execute(&self, _: Self::Args, _: ()) -> Result<(), Self::Error> {
                panic!("the candidate was never installed");
            }

            async fn close(&self) -> Result<(), Self::Error> {
                if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                    Err(std::io::Error::other("first close failed"))
                } else {
                    Ok(())
                }
            }
        }

        let closes = Arc::new(AtomicUsize::new(0));
        let binding = prepare_tool::<Candidate>().unwrap();
        let registration = prepare_registration(
            Candidate::NAME,
            binding.definition(),
            ToolCallPolicy::DirectOnly,
        )
        .unwrap()
        .attach(RuntimeTool::new(binding.attach(Candidate(closes.clone()))));
        let (mailbox, receiver) = mpsc::channel::<Option<Registration>>(1);
        assert!(mailbox.try_send(None).is_ok());
        let (started, reached_mailbox) = oneshot::channel();
        let mut operation = AgentBuildOperation::start("sdk-full-mailbox".into(), async move {
            started.send(()).unwrap();
            let returned = mailbox.send(Some(registration)).await.unwrap_err();
            let candidate = returned
                .0
                .expect("the candidate is returned on closed admission");
            let pending = close_rejected(vec![candidate]).await.unwrap_err();
            Err(ThreadError::RejectedTools(Box::new(pending)).into())
        });
        let mut wait = Box::pin(operation.wait());
        assert!(futures::poll!(&mut wait).is_pending());
        reached_mailbox.await.unwrap();
        drop(wait);
        drop(receiver);

        let error = tokio::time::timeout(Duration::from_secs(5), operation.wait())
            .await
            .unwrap()
            .unwrap_err();
        let AgentBuildError::Owner(ThreadError::RejectedTools(mut cleanup)) = error else {
            panic!("expected the untransferred candidate's cleanup: {error:?}");
        };
        assert_eq!(closes.load(Ordering::Relaxed), 1);
        cleanup.retry_close().await.unwrap();
        assert_eq!(closes.load(Ordering::Relaxed), 2);
    }
}
