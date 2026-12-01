#[authoring::tool_args]
pub struct AddArgs {
    pub left: i32,
    pub right: i32,
}

pub struct Add;

#[authoring::tool(name = "add", description = "Adds two small integers.")]
impl Add {
    async fn execute(&self, input: AddArgs) -> Result<i32, std::io::Error> {
        input
            .left
            .checked_add(input.right)
            .ok_or_else(|| std::io::Error::other("sum overflow"))
    }
}

#[test]
fn registers_the_same_author_tool_in_each_manifest() {
    let _ = authoring::Agent::builder(authoring::ModelTarget::openai("fixture-key", "fixture"))
        .tool(Add);
}
