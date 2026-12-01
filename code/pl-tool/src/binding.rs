//! Anywork workspace binding and product skill effects.
pub(crate) use any_agent::binding::program_schema;
pub use any_agent::binding::{
    BindingError, CallContext, DefinitionError, JsonError, JsonOutputError, JsonSchema, JsonTool,
    NativeTool, OpaquePayload, PreparedJsonTool, PreparedNativeTool, PreparedRegistration,
    Registration, RegistryError, Serialize, ToolCallPolicy, ToolDefinition, ToolError, ToolOutput,
    TypedTool, prepare_json_tool, prepare_native_tool, prepare_registration,
};
use pl_agent_tool::Tool;

/// Static Native boundary for a real workspace author, before handle erasure.
/// Native extension mutations remain owned by this boundary, never by ACP.
pub struct NativeWorkspaceTool<T> {
    inner: T,
    skill_view_effect: bool,
}

impl<T> NativeWorkspaceTool<T> {
    pub fn new(inner: T) -> Self {
        Self {
            inner,
            skill_view_effect: false,
        }
    }

    pub fn with_skill_view_effect(mut self) -> Self {
        self.skill_view_effect = true;
        self
    }
}

impl<T> Tool for NativeWorkspaceTool<T>
where
    T: Tool<
            Input = OpaquePayload,
            Context = crate::invocation::WorkspaceInvocation,
            Output = ToolOutput,
            Error = ToolError,
        >,
{
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        self.inner.definition()
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let extensions = self.skill_view_effect.then(|| context.extensions.clone());
        let output = self.inner.execute(input, context.into()).await?;
        match extensions {
            Some(extensions) => crate::skill::native_skill_view_effect(output, &extensions),
            None => Ok(output),
        }
    }

    async fn close(&self) -> Result<(), ToolError> {
        self.inner.close().await
    }
}
