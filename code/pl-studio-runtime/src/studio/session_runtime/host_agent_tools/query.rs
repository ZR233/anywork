//! Shared author for post-completion child evaluation.
use super::*;
use crate::studio::session_runtime::owner::ServiceError;
use crate::thread_assembler::{SessionRuntime, ThreadAssemblyError};
use serde::Serialize;

#[derive(Debug)]
pub(crate) struct QueryTool {
    pub(crate) definition: ToolDefinition,
    pub(crate) host: Arc<crate::studio::session_runtime::agents::StudioAgentHost>,
}

impl Tool for QueryTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: any_agent::context::OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
        }
        self.evaluate(input, context)
            .await
            .map_err(|error| match error.downcast::<ToolError>() {
                Ok(error) => error,
                Err(error) => ToolError::new(ServiceError(error)),
            })
    }

    async fn close(&self) -> Result<(), ToolError> {
        Ok(())
    }
}

impl QueryTool {
    async fn evaluate(
        &self,
        input: any_agent::context::OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput> {
        anyhow::ensure!(
            context.thread_id == self.host.identity.thread_id.as_str(),
            "agent query caller differs from the bound instance"
        );
        let call = pl_tool::collaboration::control::AgentCallContext {
            caller: self.host.identity.agent_id.clone(),
            call_id: context.call_id.clone(),
            cancellation: context.cancellation.clone(),
        };
        self.host.caller(&call)?;
        let owner = self.host.owner()?;
        output(
            &owner
                .evaluate_agent(
                    context.thread_id,
                    any_agent::binding::decode_tool_input(&input)?,
                )
                .await?,
        )
    }
}

impl SessionRuntime {
    fn evaluate_agent_tool(
        &self,
        host: Arc<crate::studio::session_runtime::agents::StudioAgentHost>,
    ) -> Result<Registration, ThreadAssemblyError> {
        let description = const {
            pl_agent_tool::checked_tool_description(
                "Record a final evaluation for a direct child after accepting its completed work.\nUse close_agent to record the final evaluation and close in one call. Use this tool if you need to record an evaluation while retaining the child. Pass target with the evaluation object from the latest committed report after all follow-up work has finished.",
            )
        };
        let mut definition = ToolDefinition::json(
            "evaluate_agent",
            description,
            pl_agent_tool::typed::input_schema_for::<crate::EvaluateAgentRequest>(),
        )?;
        definition = definition.with_output_schema(pl_agent_tool::typed::output_schema_for::<
            crate::EvaluateAgentReceipt,
        >())?;
        let prepared =
            prepare_registration("evaluate_agent", &definition, ToolCallPolicy::DirectOnly)?;
        Ok(prepared
            .attach(ToolHandle::new(QueryTool { definition, host }))
            .with_presentation_contract(any_agent::model::ToolPresentationContract::new(
                "builtin.evaluate_agent@1",
            )))
    }

    pub(crate) fn evaluation_registration(
        &self,
        host: Arc<crate::studio::session_runtime::agents::StudioAgentHost>,
        has_native_child: bool,
        catalog_frozen: bool,
    ) -> Result<Option<Registration>, ThreadAssemblyError> {
        if self.0.state().host.agent_services.is_none() {
            return Err(ThreadAssemblyError::Resource {
                operation: "prepare Agent query catalog",
                source: Box::new(std::io::Error::other(
                    "Agent Profile service is not configured",
                )),
            });
        }
        // An instance-frozen catalog cannot add evaluate after a later spawn. The
        // live Native catalog is rebuilt as member admission changes.
        let can_later_spawn_native = catalog_frozen
            && host
                .spawn_enabled()
                .map_err(|source| ThreadAssemblyError::Resource {
                    operation: "read Agent spawn capability",
                    source: Box::new(source),
                })?
            && host
                .spawn_profiles()
                .iter()
                .any(|profile| profile.backend == crate::AgentBackendKind::Native);
        (has_native_child || can_later_spawn_native)
            .then(|| self.evaluate_agent_tool(host))
            .transpose()
    }
}

fn output(value: &impl Serialize) -> Result<ToolOutput> {
    Ok(ToolOutput::json(serde_json::to_value(value)?))
}
