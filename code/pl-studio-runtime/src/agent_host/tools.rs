//! Stateful Native tools shared by desktop and external host assembly.

use crate::thread_assembler::ThreadAssemblyError;
use pl_agent_tool::ToolHandle;
use pl_core::tool::opaque::{Registration, ToolExposure};
use pl_tool::{
    binding::{ToolCallPolicy, prepare_native_tool, prepare_registration},
    thread_catalog::ThreadBuiltin,
};

pub(crate) fn todo() -> Result<Registration, ThreadAssemblyError> {
    let todo = prepare_native_tool::<pl_tool::todo::TodoUpdateTool>()?.with_output_schema(
        pl_tool::todo::todo_update_tool_definition()
            .output_schema()
            .cloned()
            .expect("todo author declares its result"),
    )?;
    let prepared = prepare_registration(
        pl_tool::todo::TOOL_UPDATE_TODO_LIST,
        todo.definition(),
        ToolCallPolicy::DirectOnly,
    )?;
    Ok(prepared
        .attach(ToolHandle::new(todo.attach(pl_tool::todo::TodoUpdateTool)))
        .with_extension_updates()
        .deferred())
}

pub(crate) fn discovery() -> Result<Registration, ThreadAssemblyError> {
    // Every standard catalog has discoverable operations, even without optional capabilities.
    let discover = pl_tool::discovery::DiscoverTools::prepare()?;
    let prepared = prepare_registration(
        "discover_tools",
        discover.definition(),
        ToolCallPolicy::DirectOnly,
    )?;
    Ok(prepared
        .attach(ToolHandle::new(
            discover.attach(pl_tool::discovery::DiscoverTools),
        ))
        .with_tool_discovery())
}

pub(crate) fn session_notes(
    registrations: &mut Vec<Registration>,
) -> Result<(), ThreadAssemblyError> {
    for kind in pl_tool::session_note::SessionNoteToolKind::all() {
        let definition = ThreadBuiltin::Note(*kind).declaration();
        let prepared =
            prepare_registration(definition.name(), &definition, ToolCallPolicy::DirectOnly)?;
        let registration = pl_tool::session_note::registration(*kind, prepared, definition);
        use pl_tool::session_note::SessionNoteToolKind;
        registrations.push(match kind {
            SessionNoteToolKind::Read | SessionNoteToolKind::Search => registration
                .with_exposure(ToolExposure::NestedOnly { parallel: false })
                .deferred(),
            SessionNoteToolKind::Write | SessionNoteToolKind::ApplyPatch => registration.deferred(),
        });
    }
    Ok(())
}
