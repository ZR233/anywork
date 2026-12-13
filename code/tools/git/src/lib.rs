//! Public Git tools. Only the host supplies an execution target.
use pl_agent_tool::{
    ToolDefinition,
    typed::{ArgumentError, decode_json, input_schema_for},
};
pub use pl_git::Operation;

macro_rules! tools {
    ($($kind:ident($input:ident) => $name:literal, $description:literal;)+) => {
        #[derive(Debug,Clone,Copy,PartialEq,Eq)]
        pub enum GitToolKind { $($kind,)+ }
        impl GitToolKind {
            pub fn all()->&'static [Self]{&[$(Self::$kind,)+]}
            pub fn name(self)->&'static str{match self{$(Self::$kind=>$name,)+}}
            pub fn from_name(name:&str)->Option<Self>{Self::all().iter().copied().find(|k|k.name()==name)}
            pub fn definition(self)->ToolDefinition{
                match self{$(Self::$kind=>ToolDefinition::json(
                    $name,const{pl_agent_tool::checked_tool_description($description)},
                    input_schema_for::<pl_git::$input>(),
                ).expect("valid Git declaration"),)+}
            }
            pub fn decode(self,raw:&str)->Result<Operation,ArgumentError>{
                match self{$(Self::$kind=>decode_json(raw).map(Operation::$kind),)+}
            }
        }
    };
}
tools! {
    Init(Init)=>"git_init","Initialize a Git repository in this workspace without staging or committing files.";
    Status(Status)=>"git_status","Show HEAD, index and worktree changes, untracked files and conflict stages.";
    Diff(Diff)=>"git_diff","Show a unified diff of unstaged changes, staged changes, or two local commits.";
    Add(Paths)=>"git_add","Stage changes and deletions for the given paths. Use . for the whole checkout.";
    Reset(Paths)=>"git_reset","Unstage the given paths without moving HEAD or modifying working files.";
    Commit(Commit)=>"git_commit","Commit the entire index with the given message. No automatic staging.";
    Merge(Merge)=>"git_merge","Merge one local commit or use continue or abort alone for an ongoing merge.";
}
