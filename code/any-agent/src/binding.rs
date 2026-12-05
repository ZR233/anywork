//! Host binding for typed authors, prepared before transferring resource owners.
mod options;
pub use options::{ApprovalPolicy, ToolContext, ToolOptions, prepare_tool};
use std::fmt;

pub use crate::{
    context::OpaquePayload,
    tool::{
        ToolOutput,
        opaque::{CallContext, PreparedRegistration, Registration, RegistryError, ToolError},
    },
};
pub use pl_agent_tool::typed::{JsonError, JsonSchema, TypedTool};
pub use pl_agent_tool::{DefinitionError, ToolDefinition};
use pl_agent_tool::{
    Tool,
    typed::{self, ArgumentError, InvocationError, JsonAdapter, PreparedJson},
};
pub use pl_model::completion::ToolCallPolicy;
pub use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum BindingError {
    #[error(transparent)]
    Definition(#[from] DefinitionError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
}

pub fn prepare_registration(
    tool_id: impl Into<String>,
    definition: &ToolDefinition,
    policy: ToolCallPolicy,
) -> Result<PreparedRegistration, BindingError> {
    let allow_programmatic =
        policy == ToolCallPolicy::DirectAndProgrammatic && definition.output_schema().is_some();
    Ok(Registration::prepare(
        tool_id.into(),
        definition.clone(),
        allow_programmatic,
    )?)
}

/// Validates the opaque format once at the tool boundary and borrows the original text.
pub fn tool_input_text<'a>(
    input: &'a OpaquePayload,
    format: &str,
) -> Result<&'a str, ArgumentError> {
    if input.format() != format || input.version() != 1 {
        return Err(ArgumentError::UnsupportedPayload {
            format: input.format().to_owned(),
            version: input.version(),
            expected_format: format.to_owned(),
            expected_version: 1,
        });
    }
    Ok(input.content())
}

/// Extracts the original JSON document used by static and dynamic tool authors.
pub fn json_input_text(input: &OpaquePayload) -> Result<&str, ArgumentError> {
    tool_input_text(input, "application/json")
}

/// Decodes dynamic JSON tool arguments using the same contract as the static adapter.
pub fn decode_tool_input<T: serde::de::DeserializeOwned>(
    input: &OpaquePayload,
) -> Result<T, ToolError> {
    typed::decode_json(json_input_text(input).map_err(ToolError::new)?).map_err(ToolError::new)
}

fn native_error(error: InvocationError<ToolError>) -> ToolError {
    match error {
        InvocationError::Arguments(error) => ToolError::new(error),
        InvocationError::Tool(error) => error,
    }
}

pub use pl_agent_tool::typed::output_schema_for as program_schema;

pub struct PreparedNativeTool<T: TypedTool> {
    inner: PreparedJson<T>,
    output_definition: Option<ToolDefinition>,
}

pub struct NativeTool<T: TypedTool> {
    inner: JsonAdapter<T, OpaquePayload>,
    output_definition: Option<ToolDefinition>,
}

pub fn prepare_native_tool<T>() -> Result<PreparedNativeTool<T>, DefinitionError>
where
    T: TypedTool<Output = ToolOutput, Error = ToolError>,
{
    Ok(PreparedNativeTool {
        inner: typed::prepare_json()?,
        output_definition: None,
    })
}

impl<T> PreparedNativeTool<T>
where
    T: TypedTool<Output = ToolOutput, Error = ToolError>,
{
    pub fn definition(&self) -> &ToolDefinition {
        self.output_definition
            .as_ref()
            .unwrap_or_else(|| self.inner.definition())
    }

    /// Declares this author's program data when the Rust output is already a ToolOutput.
    pub fn with_output_schema(
        mut self,
        schema: serde_json::Value,
    ) -> Result<Self, DefinitionError> {
        self.output_definition = Some(self.inner.definition().clone().with_output_schema(schema)?);
        Ok(self)
    }

    pub fn attach(self, tool: T) -> NativeTool<T> {
        NativeTool {
            inner: self.inner.attach_input(tool, json_input_text),
            output_definition: self.output_definition,
        }
    }
}

impl<T> Tool for NativeTool<T>
where
    T: TypedTool<Output = ToolOutput, Error = ToolError>,
{
    type Input = OpaquePayload;
    type Context = T::Context;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        self.output_definition
            .as_ref()
            .unwrap_or_else(|| self.inner.definition())
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: T::Context,
    ) -> Result<ToolOutput, ToolError> {
        self.inner
            .execute(input, context)
            .await
            .map_err(native_error)
    }

    async fn close(&self) -> Result<(), ToolError> {
        self.inner.close().await.map_err(native_error)
    }
}

pub struct PreparedJsonTool<T: TypedTool> {
    inner: PreparedJson<T>,
    map_context: fn(CallContext) -> T::Context,
    map_tool_error: fn(T::Error) -> ToolError,
}

pub struct JsonTool<T: TypedTool> {
    inner: JsonAdapter<T, OpaquePayload>,
    map_context: fn(CallContext) -> T::Context,
    map_tool_error: fn(T::Error) -> ToolError,
}

pub fn prepare_json_tool<T>(
    map_context: fn(CallContext) -> T::Context,
    map_tool_error: fn(T::Error) -> ToolError,
) -> Result<PreparedJsonTool<T>, DefinitionError>
where
    T: TypedTool,
    T::Output: serde::Serialize,
{
    Ok(PreparedJsonTool {
        inner: typed::prepare_json()?,
        map_context,
        map_tool_error,
    })
}

impl<T> PreparedJsonTool<T>
where
    T: TypedTool,
    T::Output: serde::Serialize,
{
    pub fn definition(&self) -> &ToolDefinition {
        self.inner.definition()
    }

    pub fn attach(self, tool: T) -> JsonTool<T> {
        JsonTool {
            inner: self.inner.attach_input(tool, json_input_text),
            map_context: self.map_context,
            map_tool_error: self.map_tool_error,
        }
    }

    pub fn with_output_schema(mut self) -> Result<Self, DefinitionError>
    where
        T::Output: JsonSchema,
    {
        self.inner = self.inner.with_output_schema()?;
        Ok(self)
    }
}

#[derive(Debug, thiserror::Error)]
#[error(
    "tool {tool:?} returned successfully, but output JSON encoding failed; side effects may have occurred; the binding did not retry execution: {source}"
)]
pub struct JsonOutputError {
    pub tool: String,
    #[source]
    pub source: JsonError,
}

impl<T> JsonTool<T>
where
    T: TypedTool,
{
    fn map_error(&self, error: InvocationError<T::Error>) -> ToolError {
        match error {
            InvocationError::Arguments(error) => ToolError::new(error),
            InvocationError::Tool(error) => (self.map_tool_error)(error),
        }
    }
}

impl<T> Tool for JsonTool<T>
where
    T: TypedTool,
    T::Output: serde::Serialize,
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
        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(crate::thread::ThreadError::Cancelled));
        }
        let output = self
            .inner
            .execute(input, (self.map_context)(context))
            .await
            .map_err(|error| self.map_error(error))?;
        let value = serde_json::to_value(output).map_err(|source| {
            ToolError::new(JsonOutputError {
                tool: self.definition().name().to_owned(),
                source,
            })
        })?;
        Ok(ToolOutput::json(value))
    }

    async fn close(&self) -> Result<(), ToolError> {
        self.inner
            .close()
            .await
            .map_err(|error| self.map_error(error))
    }
}

macro_rules! bounded_debug {
    ($($name:ident),+ $(,)?) => {$(
        impl<T: TypedTool> fmt::Debug for $name<T> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))
                    .field("inner", &self.inner)
                    .finish()
            }
        }
    )+};
}
bounded_debug!(PreparedNativeTool, NativeTool, PreparedJsonTool, JsonTool);

#[cfg(test)]
pub(crate) mod tests;
