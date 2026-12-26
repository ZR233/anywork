//! A bounded Native explorer call whose result is owned by the invoking program.
use super::*;
use crate::session::SessionRuntime;
use crate::session::delegation_models::SelectionAccount;
use any_agent::thread::inbox::ThreadMessage;
use anyhow::{Context, ensure};
use pl_tool::collaboration::{
    control::AgentCallContext,
    handoff::{AgentHandoff, AgentReport},
    thread::{AgentCloseOptions, AgentControlHost, AgentSpawn, NewThreadModelRoute},
};
use std::{sync::Mutex, time::Duration};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const PROFILE: &str = "explorer";

pub(super) fn available(host: &StudioAgentHost) -> bool {
    // The terminal dispatcher and permanent close both require the durable session owner.
    host.owner()
        .is_ok_and(|owner| owner.0.state().host.agent_services.is_some())
        && host.catalog.profiles.iter().any(|profile| {
            profile.system
                && profile.enabled
                && profile.definition.definition_id == PROFILE
                && profile.workspace_mode == crate::AgentWorkspaceMode::Unrestricted
                && profile.binding.backend() == crate::AgentBackendKind::Native
        })
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    /// One independent read-only question. Include the scope, uncertainty and expected evidence.
    #[schemars(length(min = 1))]
    task: String,
    /// Wall time from admission, including setup. Cleanup is always joined.
    #[serde(default = "default_timeout")]
    #[schemars(range(min = 1, max = 600))]
    timeout_seconds: u32,
    #[serde(default)]
    handoff: AgentHandoff,
    #[serde(default)]
    model_selection: Option<NewThreadModelRoute>,
}

fn default_timeout() -> u32 {
    120
}

impl Input {
    fn request(mut self, mode: crate::DelegationMode) -> Result<AgentSpawn> {
        ensure!(
            (1..=600).contains(&self.timeout_seconds),
            "timeoutSeconds must be 1..600"
        );
        ensure!(
            self.model_selection.is_some() == (mode == crate::DelegationMode::Automatic),
            "modelSelection is required for automatic delegation and forbidden for fixed profiles"
        );
        if let Some(selection) = &self.model_selection {
            ensure!(
                matches!(
                    SelectionAccount::parse(&selection.account_id),
                    Some(SelectionAccount::Native(_))
                ),
                "agent_once requires a model candidate for its Native explorer profile"
            );
        }
        let title = self.task.trim().chars().take(80).collect::<String>();
        self.handoff.require_findings();
        Ok(AgentSpawn {
            parallel: false,
            profile_id: PROFILE.into(),
            task_summary: title.try_into()?,
            message: format!(
                "{}\n\nOne-shot investigation, at most {} seconds including setup. Do not modify the workspace. This call ends with your report. Return any decision needed from the parent in unverified.",
                self.task, self.timeout_seconds
            ),
            handoff: self.handoff,
            model_selection: self.model_selection,
            acp_config: None,
            writable_paths: None,
            review_target_agent_id: None,
            review_feedback: None,
            metadata: serde_json::Value::Null,
        })
    }
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Output {
    agent_id: String,
    report_ref: String,
    completed: bool,
    report: AgentReport,
}

/// This ticket is bound to the child's physical incarnation before publication. No model
/// parameter or persisted metadata can redirect another child's report.
#[derive(Debug)]
pub(crate) struct DirectReport(Mutex<Option<oneshot::Sender<Answer>>>);

#[derive(Debug)]
struct Answer {
    report_ref: String,
    completed: bool,
    report: AgentReport,
}

impl DirectReport {
    fn channel() -> (Self, oneshot::Receiver<Answer>) {
        let (sender, receiver) = oneshot::channel();
        (Self(Mutex::new(Some(sender))), receiver)
    }

    pub(crate) fn deliver(&self, message: &ThreadMessage, failed: bool) {
        let sender = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(sender) = sender {
            let body = message
                .context
                .iter()
                .find_map(|part| match part {
                    any_agent::context::ContextContent::Text { text } => {
                        text.split_once("\n\n").map(|(_, body)| body)
                    }
                    _ => None,
                })
                .unwrap_or_default();
            // The receiver can already be gone on timeout. Never reroute that result to Inbox.
            let _ = sender.send(Answer {
                report_ref: message.id.clone(),
                completed: !failed,
                report: AgentReport::from_response(body),
            });
        }
    }
}

impl SessionRuntime {
    pub(in crate::studio::session) fn direct_report_child(
        &self,
        id: &str,
    ) -> Option<Arc<DirectReport>> {
        let state = self.0.state();
        let native = state.session.members.get(id)?.native().ok()?;
        native
            .attachment
            .resources
            .clone()
            .direct_report
            .get()
            .cloned()
    }
}

pub(super) fn register<S: AgentToolSink>(host: Arc<StudioAgentHost>, sink: &mut S) -> Result<()> {
    let mut schema = pl_agent_tool::typed::input_schema_for::<Input>();
    let usage = if host.delegation().mode == crate::DelegationMode::Automatic {
        schema["required"] = serde_json::json!(["task", "modelSelection"]);
        "Choose a candidate whose account group includes explorer in profileIds.\ntools.agent_once{task='Locate the public entry point', modelSelection={accountId=account,modelId=model,effort='low'}, timeoutSeconds=180}"
    } else {
        schema["properties"]
            .as_object_mut()
            .context("agent_once requires an object schema")?
            .remove("modelSelection");
        "tools.agent_once{task='Locate the public entry point', timeoutSeconds=180}"
    };
    let description = format!(
        "Run a bounded one-shot explorer and return its findings directly (supports parallel({{...}})).\n{usage} (omit effort if model has no reasoningEfforts) returns {{agentId,reportRef,completed,report}}. Run multiple independent investigations concurrently in one Lua Program via parallel({{function() return tools.agent_once{{...}} end, ...}}). State the intended outcome and what evidence suffices. Preserve essential qualifiers, scope and disclosure limits when the task is read on its own. The built-in report uses summary, findings and unverified. Format the final answer yourself. You can pass prior observations as handoff={{evidence={{{{source=path,summary=observation}}}}}}. No Inbox copy or follow-up. Use spawn_agent for ongoing collaboration."
    );
    let definition = ToolDefinition::json("agent_once", description, schema)?
        .with_output_schema(pl_agent_tool::typed::output_schema_for::<Output>())?;
    let prepared = sink.prepare(
        &definition,
        AgentToolOptions {
            // Each invocation owns its child and direct reply channel.
            parallel: true,
            presentation: None,
            documentation: ToolDocumentation::Resident,
        },
    )?;
    sink.attach(
        prepared,
        OnceTool::<S::Context> {
            definition,
            host,
            context: PhantomData,
        },
    );
    Ok(())
}

struct OnceTool<C> {
    definition: ToolDefinition,
    host: Arc<StudioAgentHost>,
    context: PhantomData<fn(C)>,
}

impl<C: AgentToolContext> Tool for OnceTool<C> {
    type Input = OpaquePayload;
    type Context = C;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(&self, input: OpaquePayload, context: C) -> Result<ToolOutput, ToolError> {
        let input = any_agent::binding::json_input_text(&input).map_err(ToolError::new)?;
        let input: Input = decode_json(input).map_err(ToolError::new)?;
        let mut call = context
            .bind(&self.host.identity)
            .map_err(ToolError::new)?
            .call;
        let caller = self.host.caller(&call).map_err(ToolError::new)?;
        let owner = self.host.owner().map_err(ToolError::new)?;
        let timeout = Duration::from_secs(input.timeout_seconds.into());
        let request = input
            .request(self.host.delegation().mode)
            .map_err(tool_error)?;
        let host = self.host.clone();
        let dispatcher = owner.review_dispatcher();
        let admitted = caller.clone();
        let admission = owner.clone();
        let cancel = call.cancellation.child_token();
        call.cancellation = cancel.clone();
        // Retain ownership through cancellation of this Lua invocation. The operation itself
        // owns the child until close, including when the caller drops the result future.
        let _guard = cancel.clone().drop_guard();
        let operation = dispatcher.run(
            caller,
            format!("agent_once:{}", call.call_id),
            move || {
                admission.ensure_agent_admission_open(&admitted)?;
                Ok(())
            },
            Box::pin(run(host, owner, call, request)),
        );
        tokio::pin!(operation);
        let outcome = tokio::select! {
            result = &mut operation => result,
            () = tokio::time::sleep(timeout) => {
                cancel.cancel();
                // Let the retained owner join the original preparation or close the live child.
                let reason = format!("agent_once exceeded {} seconds", timeout.as_secs());
                let error = match operation.await {
                    Ok(_) => anyhow::Error::msg(reason),
                    Err(error) => error.context(reason),
                };
                return Err(tool_error(error));
            }
        };
        output(outcome.map_err(tool_error)?)
    }
}

fn tool_error(error: anyhow::Error) -> ToolError {
    ToolError::new(super::super::owner::ServiceError(error))
}

async fn run(
    host: Arc<StudioAgentHost>,
    owner: SessionRuntime,
    call: AgentCallContext,
    request: AgentSpawn,
) -> Result<Output> {
    let caller = host.caller(&call)?;
    let permit = tokio::select! {
        permit = owner.agent_operation(&caller) => permit,
        () = call.cancellation.cancelled() => anyhow::bail!("agent_once cancelled"),
    };
    let (sender, receiver) = DirectReport::channel();
    // spawn_owned drops the parent admission permit before waiting, including for parallel calls.
    let spawned =
        Box::pin(host.spawn_owned(owner, call.clone(), request, permit, Some(Arc::new(sender))))
            .await?;
    let agent_id = spawned.receipt.agent_id;
    let answer = match spawned.message_error {
        Some(error) => Err(anyhow::Error::new(error)),
        None => tokio::select! {
            result = receiver => result.context("agent_once child closed without a result"),
            () = call.cancellation.cancelled() => Err(anyhow::anyhow!("agent_once cancelled")),
        },
    };
    // A cancelled call still owes final close. Keep the original caller identity and perform
    // the same relationship checks, durable ACKs and resource joins as close_agent.
    let close = Box::pin(host.close(
        AgentCallContext {
            cancellation: CancellationToken::new(),
            ..call
        },
        &agent_id,
        AgentCloseOptions::skip_evaluation(false),
    ))
    .await
    .with_context(|| format!("close agent_once child {agent_id}"))?;
    ensure!(
        close.error.is_none(),
        "could not close agent_once child {agent_id}: {:?}",
        close.error
    );
    let answer = answer?;
    Ok(Output {
        agent_id,
        report_ref: answer.report_ref,
        completed: answer.completed,
        report: answer.report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DelegationMode::{Automatic, Profile};
    use any_agent::context::{AgentMessageKind, ContextContent};
    use serde_json::json;

    #[test]
    fn once_accepts_only_bounded_tasks_using_the_current_delegation_mode() {
        let input = |value| serde_json::from_value::<Input>(value).unwrap();
        for seconds in [0, 601] {
            assert!(
                input(json!({"task":"scope","timeoutSeconds":seconds}))
                    .request(Profile)
                    .is_err()
            );
        }
        assert!(input(json!({"task":"  "})).request(Profile).is_err());
        assert!(input(json!({"task":"scope"})).request(Automatic).is_err());
        let routed =
            json!({"task":"scope","modelSelection":{"accountId":"fixture","modelId":"test"}});
        assert!(input(routed.clone()).request(Profile).is_err());
        let request = input(routed).request(Automatic).unwrap();
        assert_eq!(request.profile_id, PROFILE);
        assert_eq!(request.model_selection.unwrap().model_id, "test");
        assert!(
            input(json!({"task":"scope","modelSelection":{"accountId":"acp:fixture","modelId":"test"}}))
                .request(Automatic)
                .is_err()
        );
        let reserved_native = input(json!({"task":"scope","modelSelection":{"accountId":"native:acp:fixture","modelId":"test"}}))
            .request(Automatic)
            .unwrap();
        assert_eq!(
            reserved_native.model_selection.unwrap().account_id,
            "native:acp:fixture"
        );
        assert!(
            serde_json::from_value::<Input>(json!({"task":"scope","profileId":"developer"}))
                .is_err()
        );
    }

    #[test]
    fn first_terminal_report_wins_and_failure_is_not_an_empty_verdict() {
        let (slot, mut receiver) = DirectReport::channel();
        let mut message = ThreadMessage {
            id: "first".into(),
            source_id: "studio.child:worker".into(),
            kind: AgentMessageKind::Report,
            payload: OpaquePayload::text("metadata"),
            context: vec![ContextContent::Text {
                text: "header\n\nincomplete".into(),
            }],
        };
        slot.deliver(&message, true);
        message.id = "second".into();
        slot.deliver(&message, false);
        let answer = receiver.try_recv().unwrap();
        assert_eq!(answer.report_ref, "first");
        assert!(!answer.completed);
        assert!(!answer.report.structured);
        assert_eq!(answer.report.summary, "incomplete");
    }
}
