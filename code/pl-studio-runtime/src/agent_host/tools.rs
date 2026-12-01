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

use any_agent::{context::ContextContent, thread::RuntimeFact};
use pl_tool::execution_domain::{ExecutionDomainStatus, ThreadExecutionDomains};

pub(crate) fn execution_facts(domains: &ThreadExecutionDomains) -> Vec<RuntimeFact> {
    use std::fmt::Write;

    let mut platform = String::from(
        "Platform\nThe default execution domain is workspace (the project). exec_command and apply_patch select a domain per call; ordinary file, Git, LSP and image tools stay on workspace. Use host for Studio host files and skills. Files do not synchronize across domains.\n",
    );
    let mut files = String::from(
        "Execution-side session paths are absolute on the listed target. Read command captures on their original domain or through the original task receipt. Create uploads only when needed; create the Python environment with `uv venv <path>`, then install with `uv pip --python <path>`. Never install into global Python.\n",
    );
    for summary in domains.summaries() {
        let domain = summary.id.as_str();
        let state = match &summary.status {
            ExecutionDomainStatus::Ready => "Ready".to_owned(),
            ExecutionDomainStatus::Unavailable(reason) => format!("Unavailable ({reason})"),
        };
        let canonical = domains
            .canonical_domain_id(domain)
            .ok()
            .map(|id| id.as_str());
        let alias = canonical.filter(|id| *id != domain);
        let _ = writeln!(
            platform,
            "- {domain}: {} · {state} · os={} · arch={} · shell={} · default_cwd={} · transport={} · exec_command={} · apply_patch={}{}",
            summary.display_label,
            summary.os.as_deref().unwrap_or("unknown"),
            summary.arch.as_deref().unwrap_or("unknown"),
            summary
                .shell
                .map(|shell| shell.as_str())
                .unwrap_or("unavailable"),
            summary.default_cwd.as_deref().unwrap_or("unknown"),
            summary.transport.as_deref().unwrap_or("unknown"),
            summary.commands,
            matches!(
                summary.patch,
                Some(pl_tool::workspace::WorkspaceMutability::ReadWrite)
            ),
            alias
                .map(|id| format!(" · alias of {id}"))
                .unwrap_or_default(),
        );
        if alias.is_some() {
            continue;
        }
        let layout = domains
            .lease(domain)
            .ok()
            .and_then(|lease| lease.session_files())
            .or_else(|| {
                (domain == "workspace")
                    .then(|| domains.workspace().workspace().session_files())
                    .flatten()
            });
        if let (Some(root), Some(layout)) = (summary.default_cwd.as_deref(), layout) {
            let _ = writeln!(files, "- {domain}");
            for (label, relative) in [
                ("scratch", layout.scratch()),
                ("artifacts", layout.artifacts()),
                ("commands", layout.commands()),
                ("uploads", layout.uploads()),
                ("Python environment", layout.python_environment()),
            ] {
                let path = if summary.os.as_deref() == Some("windows") {
                    std::path::Path::new(root)
                        .join(relative)
                        .display()
                        .to_string()
                } else {
                    format!("{}/{}", root.trim_end_matches('/'), relative.display())
                };
                let _ = writeln!(files, "  {label}: {path}");
            }
        }
    }
    vec![
        runtime_text_fact(PLATFORM_SOURCE, platform),
        runtime_text_fact(SESSION_FILES_SOURCE, files),
    ]
}

pub(crate) const PLATFORM_SOURCE: &str = "studio.platform";
pub(crate) const SESSION_FILES_SOURCE: &str = "studio.session-files";

pub(crate) fn runtime_text_fact(source: &str, text: String) -> RuntimeFact {
    RuntimeFact {
        source_id: source.into(),
        content: vec![ContextContent::Text { text: text.into() }],
    }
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

#[cfg(test)]
mod execution_fact_tests {
    use super::*;
    use pl_tool::{
        command::WorkspaceExecutionBinding,
        execution_domain::{ExecutionDomainId, ExecutionDomainLease},
        workspace::{AgentWorkspace, SessionFiles, ToolWorkspace},
    };

    #[test]
    fn execution_facts_keep_domain_layouts_and_semantics_across_executor_generations()
    -> anyhow::Result<()> {
        let project = tempfile::tempdir()?;
        let host = tempfile::tempdir()?;
        let facts = || -> anyhow::Result<Vec<RuntimeFact>> {
            let binding = WorkspaceExecutionBinding::new(
                pl_remote_helper::Executor::local()?,
                project.path().to_str().unwrap(),
            )?;
            let domains = ThreadExecutionDomains::single(
                ToolWorkspace::new(AgentWorkspace::local(project.path())),
                ExecutionDomainLease::new(binding, "local", Some(SessionFiles::new("facts"))),
                "Project",
                Some("local".into()),
            )
            .with_domain(
                ExecutionDomainId::new("host")?,
                ExecutionDomainLease::new(
                    WorkspaceExecutionBinding::new(
                        pl_remote_helper::Executor::local()?,
                        host.path().to_str().unwrap(),
                    )?,
                    "local",
                    Some(SessionFiles::flat("facts")),
                ),
                "Studio host",
                Some("local".into()),
                None,
            )?;
            Ok(execution_facts(&domains))
        };
        let first = facts()?;
        assert_eq!(
            first,
            facts()?,
            "executor generation is not model-visible semantics"
        );
        assert_eq!(
            first
                .iter()
                .map(|fact| fact.source_id.as_str())
                .collect::<Vec<_>>(),
            ["studio.platform", "studio.session-files"]
        );
        let text = |fact: &RuntimeFact| {
            fact.content
                .iter()
                .map(|part| match part {
                    ContextContent::Text { text } => text.to_string(),
                    _ => panic!("execution facts contain text only"),
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let platform = text(&first[0]);
        assert!(platform.contains("- workspace: Project"));
        assert!(platform.contains("- host: Studio host"));
        assert!(platform.contains("exec_command=false"));
        let files = text(&first[1]).replace('\\', "/");
        assert!(
            files.contains(&format!("{}/temp/commands", host.path().display()).replace('\\', "/"))
        );
        assert!(!files.contains(&format!("{}/.anywork", host.path().display()).replace('\\', "/")));
        assert!(files.contains(
            &format!("{}/.anywork/sessions/", project.path().display()).replace('\\', "/")
        ));
        assert!(
            !host.path().join("temp").exists(),
            "fact projection created host directories"
        );
        Ok(())
    }
}
