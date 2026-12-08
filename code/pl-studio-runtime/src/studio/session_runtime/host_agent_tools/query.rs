//! Native adapter for post-completion child evaluation.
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
        anyhow::ensure!(
            self.host.identity.parent_agent_id.is_none(),
            "delegation tools are root-only"
        );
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
    pub(crate) fn agent_query_tools(
        &self,
        host: Arc<crate::studio::session_runtime::agents::StudioAgentHost>,
        has_native_child: bool,
    ) -> Result<Vec<Registration>, ThreadAssemblyError> {
        if self.0.state().agent_services.is_none() {
            return Err(ThreadAssemblyError::Resource {
                operation: "prepare Agent query catalog",
                source: Box::new(std::io::Error::other(
                    "Agent Profile service is not configured",
                )),
            });
        }
        if !(has_native_child && host.identity.parent_agent_id.is_none()) {
            return Ok(Vec::new());
        }
        let name = "evaluate_agent";
        let description = const {
            pl_agent_tool::checked_tool_description(
                "Record a final evaluation for a direct child after accepting its completed work.\nUse close_agent to record the final evaluation and close in one call. Use this tool if you need to record an evaluation while retaining the child. Pass target with the evaluation object from the latest committed report after all follow-up work has finished.",
            )
        };
        let definition = ToolDefinition::json(
            name,
            description,
            pl_agent_tool::typed::input_schema_for::<crate::EvaluateAgentRequest>(),
        )?
        .with_output_schema(pl_agent_tool::typed::output_schema_for::<
            crate::EvaluateAgentReceipt,
        >())?;
        let prepared = prepare_registration(name, &definition, ToolCallPolicy::DirectOnly)?;
        Ok(vec![
            prepared
                .attach(ToolHandle::new(QueryTool { definition, host }))
                .with_presentation_contract(any_agent::model::ToolPresentationContract::new(
                    "builtin.evaluate_agent@1",
                )),
        ])
    }
}

fn output(value: &impl Serialize) -> Result<ToolOutput> {
    Ok(ToolOutput::json(serde_json::to_value(value)?))
}
