use any_agent as authoring;

include!("../../author_tool.rs");

pub fn register(builder: any_agent::AgentBuilder) -> any_agent::AgentBuilder {
    fn uses_original_tool_trait(_: &impl pl_agent_tool::typed::TypedTool) {}
    uses_original_tool_trait(&Add);
    builder.tool(Add)
}
