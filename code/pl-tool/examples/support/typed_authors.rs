use any_agent::tool::opaque::{Registration, ToolError};
use pl_agent_tool::ToolHandle;
use pl_tool::binding::{BindingError, ToolCallPolicy, prepare_json_tool, prepare_registration};

#[pl_agent_tool::tool_args]
#[serde(deny_unknown_fields)]
pub struct AddArgs {
    /// First integer.
    pub left: i64,
    /// Second integer.
    pub right: i64,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct Sum {
    pub value: i64,
}

#[derive(Debug, thiserror::Error)]
#[error("integer addition overflow")]
pub struct AddError;

pub struct Add {
    offset: i64,
}

#[pl_agent_tool::tool(name = "add")]
impl Add {
    /// Adds two integers and the fixed offset.
    async fn execute(&self, args: AddArgs, _context: ()) -> Result<Sum, AddError> {
        let value = args
            .left
            .checked_add(args.right)
            .and_then(|sum| sum.checked_add(self.offset))
            .ok_or(AddError)?;
        Ok(Sum { value })
    }
}

pub fn register_add(offset: i64) -> Result<Registration, BindingError> {
    let tool = prepare_json_tool::<Add>(|_| (), ToolError::new)?.with_output_schema()?;
    let registration =
        prepare_registration("example.add", tool.definition(), ToolCallPolicy::DirectOnly)?;
    Ok(registration.attach(ToolHandle::new(tool.attach(Add { offset }))))
}
