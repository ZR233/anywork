//! Native adapters for saved-session queries and task evaluations.
use super::*;
use crate::studio::session_runtime::owner::{ServiceError, query::*};
use crate::thread_assembler::{SessionRuntime, ThreadAssemblyError};
use anyhow::Context as _;
use serde::Serialize;
#[derive(Debug)]
pub(crate) enum Kind {
    Session,
    Evaluate,
}
#[derive(Debug)]
pub(crate) struct QueryTool {
    pub(crate) definition: ToolDefinition,
    pub(crate) host: Arc<crate::studio::session_runtime::agents::StudioAgentHost>,
    pub(crate) kind: Kind,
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
        self.query(input, context)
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
    async fn query(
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
        let services = {
            let state = owner.0.state();
            state
                .agent_services
                .clone()
                .context("agent product queries were not configured")?
        };
        if matches!(self.kind, Kind::Evaluate) {
            anyhow::ensure!(
                self.host.identity.parent_agent_id.is_none(),
                "delegation tools are root-only"
            );
        }
        match &self.kind {
            Kind::Session => {
                let mut input: SessionInput = any_agent::binding::decode_tool_input(&input)?;
                let caller = services.identity(&context.thread_id)?;
                let target = crate::AgentId::new(&input.target)?;
                input.target = services
                    .events
                    .member_identity(&caller.session_id, &target)
                    .context("agent session target is outside the caller's session")?
                    .thread_id
                    .to_string();
                let read = async {
                    let path = services
                        .authorize(&context.thread_id, &input.target)
                        .await?;
                    output(
                        &services
                            .session_page(input, path, &context.cancellation)
                            .await?,
                    )
                };
                tokio::select! {
                    biased;
                    () = context.cancellation.cancelled() => {
                        Err(ToolError::new(any_agent::thread::ThreadError::Cancelled).into())
                    }
                    result = read => result,
                }
            }
            Kind::Evaluate => output(
                &owner
                    .evaluate_agent(
                        context.thread_id,
                        any_agent::binding::decode_tool_input(&input)?,
                    )
                    .await?,
            ),
        }
    }
}
impl SessionRuntime {
    pub(crate) fn evaluate_agent_tool(
        &self,
        host: Arc<crate::studio::session_runtime::agents::StudioAgentHost>,
    ) -> Result<Registration, ThreadAssemblyError> {
        if self.0.state().agent_services.is_none() {
            return Err(ThreadAssemblyError::Resource {
                operation: "prepare Agent query catalog",
                source: Box::new(std::io::Error::other(
                    "Agent Profile service is not configured",
                )),
            });
        }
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
            .attach(ToolHandle::new(QueryTool {
                definition,
                host,
                kind: Kind::Evaluate,
            }))
            .with_presentation_contract(any_agent::model::ToolPresentationContract::new(
                "builtin.evaluate_agent@1",
            )))
    }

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
        let definitions = vec![(
            "read_agent_session",
            const {
                pl_agent_tool::checked_tool_description(
                    "Read an agent's saved timeline without activating it.\nCall tools.read_agent_session{target=agentId}. Filter returned items by turnId when checking a known turn. Continuation cursors keep the original history watermark and filters.",
                )
            },
            Kind::Session,
            pl_agent_tool::typed::input_schema_for::<SessionInput>(),
        )];
        let include_evaluation = has_native_child && host.identity.parent_agent_id.is_none();
        definitions
            .into_iter()
            .map(|(name, description, kind, schema)| {
                let definition = ToolDefinition::json(name, description, schema)?;
                let prepared = prepare_registration(name, &definition, ToolCallPolicy::DirectOnly)?;
                let contract = match &kind {
                    Kind::Session => "builtin.read_agent_session@1",
                    Kind::Evaluate => "builtin.evaluate_agent@1",
                };
                let registration = prepared
                    .attach(ToolHandle::new(QueryTool {
                        definition,
                        host: host.clone(),
                        kind,
                    }))
                    .with_presentation_contract(any_agent::model::ToolPresentationContract::new(
                        contract,
                    ));
                Ok(registration)
            })
            .collect::<Result<Vec<_>, _>>()
            .and_then(|mut registrations| {
                if include_evaluation {
                    registrations.push(self.evaluate_agent_tool(host)?);
                }
                Ok(registrations)
            })
    }
}

fn output(value: &impl Serialize) -> Result<ToolOutput> {
    Ok(ToolOutput::json(serde_json::to_value(value)?))
}
