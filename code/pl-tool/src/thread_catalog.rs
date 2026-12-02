//! Stable declarations for the opaque Thread tool implementations.
use crate::{session_note::SessionNoteToolKind, task_control::TaskControlKind};
use pl_agent_tool::ToolDefinition;

/// Tool-owned schema and descriptions, without provider encoding or mutable task state.
#[derive(Debug, Clone, Copy)]
pub enum ThreadBuiltin {
    ViewImage,
    ShowFiles,
    ListTasks,
    Sleep,
    Exec,
    WriteStdin,
    File(crate::workspace_file::WorkspaceFileToolKind),
    FinishTurn,
    AskUser,
    Todo,
    Discover,
    Task(TaskControlKind),
    Note(SessionNoteToolKind),
}

impl ThreadBuiltin {
    /// Returns the deterministic declaration for this implementation's actual input contract.
    pub fn declaration(self) -> ToolDefinition {
        match self {
            Self::ListTasks => crate::task_control::ListTasksTool::declaration(),
            Self::Sleep => any_agent::control::sleep::SleepTool::declaration(),
            Self::ViewImage => crate::image::thread_view_image_tool_definition(),
            Self::ShowFiles => crate::file_display::thread_show_files_tool_definition(),
            Self::File(kind) => kind.definition(),
            Self::WriteStdin => crate::exec::write_stdin_definition(),
            Self::Exec => crate::exec::exec_definition(),
            Self::FinishTurn => crate::finish_turn::declaration(),
            Self::AskUser => crate::request_user_input::ask_user_tool_definition(),
            Self::Todo => crate::todo::todo_update_tool_definition(),
            Self::Discover => crate::discover_tools::discover_tools_definition(),
            Self::Task(TaskControlKind::Wait) => crate::task_control::wait_definition(),
            Self::Task(TaskControlKind::Query) => crate::task_control::query_definition(),
            Self::Task(TaskControlKind::Cancel) => crate::task_control::cancel_definition(),
            Self::Note(kind) => kind.declaration(),
        }
    }
}
