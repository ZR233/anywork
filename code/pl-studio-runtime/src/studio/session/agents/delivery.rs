//! Once accepted, a child input is never replayed to repair observation.
//! Both spawn and send enter here with their member permits still held.
use super::super::{run_ref, wake_leases};
use super::*;
use any_agent::{
    context::AgentMessageKind,
    thread::{AgentHost, inbox::ThreadMessage, input::InputDriverOptions},
};

pub(super) enum Delivery<'a> {
    Native {
        child: &'a AgentHost,
        options: InputDriverOptions,
        kind: AgentMessageKind,
        message_id: String,
    },
    Acp {
        resources: &'a AcpResources,
        context: &'a AgentCallContext,
        initial: bool,
    },
}

impl StudioAgentHost {
    pub(super) async fn deliver(
        &self,
        owner: &SessionRuntime,
        id: &str,
        message: String,
        target: Delivery<'_>,
    ) -> Result<AcceptedRun, ControlError> {
        // Acquire before either engine can complete. An unbound guard drops
        // only this attempted delivery; a bound one belongs to the terminal.
        let caller = self.identity.thread_id.as_str();
        let lease = owner.acquire_child_wake_lease(caller, id);
        let receipt_wake = if self.selection.mode == pl_protocol::DelegationMode::Automatic {
            lease.ticket.clone()
        } else {
            None
        };
        let (run_ref, sequence) = match target {
            Delivery::Native {
                child,
                options,
                kind,
                message_id,
            } => {
                let input = ThreadMessage {
                    kind,
                    id: message_id,
                    source_id: format!("agent:{caller}"),
                    payload: OpaquePayload::text(message.clone()),
                    context: vec![ContextContent::Text {
                        text: Arc::from(message),
                    }],
                };
                let sequence = submit_native(owner, id, child, options, input).await?;
                lease.bind_native_message(sequence);
                (run_ref::native(id, sequence), Some(sequence))
            }
            Delivery::Acp {
                resources,
                context,
                initial,
            } => {
                let run = resources
                    .submit_collaboration_prompt(
                        vec![crate::acp_schema::ContentBlock::Text(
                            pl_acp::session::schema::TextContent::new(message),
                        )],
                        initial,
                        &context.cancellation,
                    )
                    .await
                    .map_err(ControlError::service)?;
                lease.bind_acp_run(wake_leases::acp_run_key(run));
                (
                    run_ref::acp(&resources.generation, run.instance, run.sequence),
                    None,
                )
            }
        };
        Ok(AcceptedRun {
            run_ref,
            sequence,
            receipt_wake,
        })
    }

    /// Observation is a separate parent-side action, never a rollback of a child input.
    pub(super) async fn observe_accepted_run(&self, run_ref: &str) -> Option<String> {
        let error = self.bind_accepted_run(run_ref).await.err()?;
        tracing::warn!(run_ref, %error, "accepted child run could not be registered for observation");
        Some(format!(
            "Task accepted; parent observation registration failed: {error}. Do not replay."
        ))
    }

    async fn bind_accepted_run(&self, run_ref: &str) -> Result<(), ControlError> {
        // The Core Owner only trusts bindings made by this authorized dispatch path, not
        // arbitrary strings supplied by MCP clients or mentioned in an incoming report.
        let AgentHostResources::Acp(resources) = &self.resources else {
            return Ok(());
        };
        let resources = resources.upgrade().ok_or(ControlError::Closed)?;
        let owner = resources.program_owner.get().ok_or(ControlError::Closed)?;
        owner
            .bind_wake_key(run_ref.to_owned())
            .await
            .map_err(ControlError::service)?;
        tracing::trace!(
            target: "pl_studio_runtime::acp_host_call_evidence",
            record_json = %serde_json::json!({
                "kind": "acp_wait_fact",
                "version": 1,
                "fact": "childAccepted",
                "callerAgentId": self.identity.agent_id.as_str(),
                "runtimeInstance": resources.instance,
                "runRef": run_ref,
            }),
            "acp_wait_fact"
        );
        Ok(())
    }
}

async fn submit_native(
    owner: &SessionRuntime,
    id: &str,
    child: &AgentHost,
    options: InputDriverOptions,
    message: ThreadMessage,
) -> Result<u64, ControlError> {
    match owner.adjudicate_message(id, &message) {
        DeliveryDisposition::Receipt(sequence) => Ok(sequence),
        DeliveryDisposition::New => {
            owner
                .prepare_input_admission(id, child)
                .await
                .map_err(ControlError::service)?;
            child
                .send_message_and_continue(message, options)
                .await
                .map_err(ThreadAssemblyError::from)
                .map_err(ControlError::service)
        }
        DeliveryDisposition::Conflict => Err(ControlError::service(
            ThreadAssemblyError::MessageConflict(message.id),
        )),
    }
}
