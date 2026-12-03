//! Stable declarations for the opaque Thread tool implementations.
use crate::session_note::SessionNoteToolKind;
use pl_agent_tool::ToolDefinition;

/// Tool-owned schema and descriptions, without provider encoding or mutable task state.
#[derive(Debug, Clone, Copy)]
pub enum ThreadBuiltin {
    ViewImage,
    ShowFiles,
    Exec,
    File(crate::workspace_file::WorkspaceFileToolKind),
    AskUser,
    Todo,
    Discover,
    Note(SessionNoteToolKind),
}

impl ThreadBuiltin {
    /// Returns the deterministic declaration for this implementation's actual input contract.
    pub fn declaration(self) -> ToolDefinition {
        match self {
            Self::ViewImage => crate::image::thread_view_image_tool_definition(),
            Self::ShowFiles => crate::file_display::thread_show_files_tool_definition(),
            Self::File(kind) => kind.definition(),
            Self::Exec => crate::exec::exec_definition(),
            Self::AskUser => crate::request_user_input::ask_user_tool_definition(),
            Self::Todo => crate::todo::todo_update_tool_definition(),
            Self::Discover => any_agent::control::discover_tools::discover_tools_definition(),
            Self::Note(kind) => kind.declaration(),
        }
    }
}
