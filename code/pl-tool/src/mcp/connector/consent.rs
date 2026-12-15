//! DSH's 2025 form requests carry no parent RPC id. Bind them only during a
//! single desktop invocation, and retire a connection on ambiguous completion.
use super::ConnectedMcp;
use crate::request_user_input::{MCP_DECISION_ID, UserQuestion, UserQuestionOption};
use any_agent::{context::OpaquePayload, thread::TaskAccess};
use rmcp::{model::*, service::ServiceError};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

static DESKTOP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Default)]
pub(super) struct ConsentSlot(Mutex<Option<Arc<Invocation>>>);

struct Invocation {
    tasks: TaskAccess,
    done: CancellationToken,
    waiting: tokio::sync::watch::Sender<Wait>,
}

#[derive(Clone, Copy, Default)]
struct Wait {
    since: Option<Instant>,
    elapsed: Duration,
}

struct Bound<'a>(&'a ConsentSlot);
impl Drop for Bound<'_> {
    fn drop(&mut self) {
        if let Some(call) = self
            .0
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            call.done.cancel();
        }
    }
}

struct Question(Arc<Invocation>);
impl Drop for Question {
    fn drop(&mut self) {
        self.0.waiting.send_modify(|wait| {
            if let Some(start) = wait.since.take() {
                wait.elapsed += start.elapsed();
            }
        });
    }
}

impl ConnectedMcp {
    pub(crate) async fn call_bound_tool(
        &self,
        name: String,
        arguments: serde_json::Value,
        timeout: Duration,
        cancellation: &CancellationToken,
        tasks: Option<TaskAccess>,
    ) -> Result<CallToolResult, ServiceError> {
        if self.identity.desktop_home.get().is_none() {
            return self
                .call_tool_timed(name, arguments, timeout, cancellation)
                .await;
        }
        let rejected = |message: &str| ServiceError::Cancelled {
            reason: Some(message.to_owned()),
        };
        let tasks = tasks.ok_or_else(|| rejected("Computer Use requires an interactive call"))?;
        let _exclusive = DESKTOP
            .try_lock()
            .map_err(|_| rejected("The desktop is busy in another call"))?;
        tasks
            .validate_execution()
            .await
            .map_err(|_| rejected("Computer Use caller expired"))?;
        let slot = &self.identity.consent;
        let bound = Bound(slot);
        *slot
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(Invocation {
            tasks,
            done: cancellation.child_token(),
            waiting: tokio::sync::watch::Sender::new(Wait::default()),
        }));
        let result = self
            .call_tool_timed(name, arguments, timeout, cancellation)
            .await;
        drop(bound);
        if result.is_err() {
            // Cancellation is advisory in MCP. Never let a late prompt from this
            // RPC be delivered to the next call or overlap a second desktop user.
            let _ = self.close().await;
        }
        result
    }
}

impl ConsentSlot {
    fn current(&self) -> Option<Arc<Invocation>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) async fn deadline(&self, deadline: Instant) {
        let Some(call) = self.current() else {
            return tokio::time::sleep_until(deadline).await;
        };
        let mut changes = call.waiting.subscribe();
        loop {
            let wait = *changes.borrow_and_update();
            tokio::select! {
                _ = tokio::time::sleep_until(deadline + wait.elapsed), if wait.since.is_none() => return,
                _ = changes.changed() => {},
            }
        }
    }

    pub(super) async fn answer(
        &self,
        request: ElicitRequestParams,
        cancelled: CancellationToken,
    ) -> ElicitResult {
        let decline = || ElicitResult::new(ElicitationAction::Decline);
        let cancel = || ElicitResult::new(ElicitationAction::Cancel);
        let Some(call) = self.current() else {
            return decline();
        };
        let Some(question) = decision_question(request) else {
            return decline();
        };
        if !call.waiting.send_if_modified(|wait| {
            if wait.since.is_some() {
                return false;
            }
            wait.since = Some(Instant::now());
            true
        }) {
            return decline();
        }
        let _question = Question(call.clone());
        let Ok(body) = serde_json::to_string(&[&question]) else {
            return decline();
        };
        let Ok(payload) =
            OpaquePayload::new(crate::request_user_input::MCP_DECISION_FORMAT, 1, body)
        else {
            return decline();
        };
        let response = tokio::select! {
            biased;
            () = call.done.cancelled() => return cancel(),
            () = cancelled.cancelled() => return cancel(),
            result = call.tasks.interact(payload) => result,
        };
        let Ok(response) = response else {
            return cancel();
        };
        if call.done.is_cancelled() || cancelled.is_cancelled() {
            return cancel();
        }
        if response.payload.format() != "pl.studio.user-answer" || response.payload.version() != 1 {
            return decline();
        }
        let Ok(data) = serde_json::from_str::<serde_json::Value>(response.payload.content()) else {
            return decline();
        };
        let Some([answer]) = data["answers"][MCP_DECISION_ID]["answers"]
            .as_array()
            .map(Vec::as_slice)
        else {
            return decline();
        };
        if !question
            .options
            .iter()
            .flatten()
            .any(|o| Some(o.label.as_str()) == answer.as_str())
        {
            return decline();
        }
        ElicitResult::new(ElicitationAction::Accept)
            .with_content(serde_json::json!({"decision":answer}))
    }
}

fn decision_question(request: ElicitRequestParams) -> Option<UserQuestion> {
    let ElicitRequestParams::FormElicitationParams {
        message,
        mut requested_schema,
        ..
    } = request
    else {
        return None;
    };
    if message.trim().is_empty()
        || requested_schema.properties.len() != 1
        || !requested_schema
            .required
            .as_deref()
            .is_some_and(|keys| keys == ["decision"])
    {
        return None;
    }
    let PrimitiveSchemaDefinition::Enum(EnumSchema::Single(SingleSelectEnumSchema::Untitled(
        choices,
    ))) = requested_schema.properties.remove("decision")?
    else {
        return None;
    };
    let mut seen = std::collections::HashSet::new();
    if choices.enum_.is_empty()
        || choices
            .enum_
            .iter()
            .any(|s| s.trim().is_empty() || !seen.insert(s))
    {
        return None;
    }
    Some(UserQuestion {
        id: MCP_DECISION_ID.into(),
        header: "DeepSeek Computer Use".into(),
        question: message,
        options: Some(
            choices
                .enum_
                .into_iter()
                .map(|label| UserQuestionOption {
                    label,
                    description: String::new(),
                })
                .collect(),
        ),
    })
}
