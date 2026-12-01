//! Stateful Native tools shared by desktop and external host assembly.

use crate::thread_assembler::ThreadAssemblyError;
use any_agent::tool::opaque::{Registration, ToolExposure};
use pl_agent_tool::ToolHandle;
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
    let discover = pl_tool::discover_tools::DiscoverTools::prepare()?;
    let prepared = prepare_registration(
        "discover_tools",
        discover.definition(),
        ToolCallPolicy::DirectOnly,
    )?;
    Ok(prepared
        .attach(ToolHandle::new(
            discover.attach(pl_tool::discover_tools::DiscoverTools),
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

use pl_tool::workspace::ToolWorkspace;

/// Latest `studio.session-files` fact from the bound layout, not a second string source.
pub(crate) fn session_files_fact(
    workspace: &ToolWorkspace,
) -> Option<any_agent::thread::RuntimeFact> {
    let files = workspace.workspace().session_files()?;
    let posix = |path: std::path::PathBuf| path.to_string_lossy().replace('\\', "/");
    let text = format!(
        "Current execution workspace root: {}. Use this current root even if older history refers to a previous workspace.\n\
         Execution-side session files for this Thread (workspace-relative):\n\
         scratch: {}\n\
         artifacts: {}\n\
         commands: {}\n\
         uploads: {}\n\
         Python environment: {} (create on demand with `uv venv <path>`, then use `uv pip --python <path>`; never install into global Python).\n\
         These paths belong to the current workspace root and execution target. \
         They are not the host's internal session database, transfer cache, or \
         another Thread's directories.",
        posix(workspace.root().to_owned()),
        posix(files.scratch()),
        posix(files.artifacts()),
        posix(files.commands()),
        posix(files.uploads()),
        posix(files.python_environment()),
    );
    Some(any_agent::thread::RuntimeFact {
        source_id: "studio.session-files".into(),
        content: vec![any_agent::context::ContextContent::Text { text: text.into() }],
    })
}

/// The provider route and registered search functions share the same resolved plan.
pub(crate) fn web_search(
    config: &crate::StudioConfig,
    route: &pl_model::config::ResolvedModelRoute,
) -> anyhow::Result<pl_tool::search::ThreadSearchBinding> {
    let mut search = pl_tool::search::plan_web_searches(
        &config.models,
        route,
        &config.web_search,
        &pl_tool::search::WebSearchDeepSeekOptions {
            enabled: config.deepseek_web_search.enabled,
            fetch_enabled: config.deepseek_web_search.fetch_enabled,
        },
    )?
    .build_thread(&config.web_search)?;
    search
        .hosted
        .extend(crate::programmatic::hosted_tool(route));
    search.tools = search
        .tools
        .into_iter()
        .map(|registration| {
            registration
                .with_exposure(ToolExposure::NestedOnly { parallel: false })
                .deferred()
        })
        .collect();
    Ok(search)
}

pub(crate) fn image_generation(
    tools: crate::thread_assembler::StudioThreadTools,
    config: &crate::StudioConfig,
    store: &crate::resource_store::FileResourceStore,
) -> anyhow::Result<crate::thread_assembler::StudioThreadTools> {
    if let Some(backend) = config.models.image_generation_backend()?.backend {
        return Ok(tools.with_image_generation(
            backend,
            std::sync::Arc::new(crate::thread_assembler::media::MediaHost(store.clone())),
        )?);
    }
    Ok(tools)
}
