//! Small, model-visible availability facts, derived from this step's authorized catalog.
//! A fact does not request a step. The owner coalesces equal content and clears absent sources.
//!
//! Native `RuntimeFact` and ACP `[Studio Host State]` share the same sanitized capability index
//! builder below so third-party free-text descriptions and full schemas stay in on-demand
//! discovery (`api` / `anywork_api`).
use crate::{
    ThreadMcpLifecycleKind, ThreadMcpStateSnapshot,
    studio::thread_factory::tool_bindings::ToolBinding,
};
use any_agent::{
    context::ContextContent,
    thread::{RuntimeFact, context_preparation::ContextPreparationRequest},
    tool::opaque::ProgramCatalogEntry,
};
use pl_lsp::runtime::{LspActivityKind, LspWorkspaceLease};
use pl_tool::{mcp::McpTurnLease, skill::SkillCatalog};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const LSP: &str = "studio.native.tool_sdk.lsp";
const MCP: &str = "studio.native.tool_sdk.mcp";
const SKILLS: &str = "studio.native.tool_sdk.skills";
const MAX_SKILL_LABELS: usize = 4;
const MAX_LSP_LABELS: usize = 8;
const MAX_MCP_GROUPS: usize = 16;
const MAX_TOOLS_PREVIEW_PER_GROUP: usize = 8;
const MAX_LABEL_BYTES: usize = 32;
const MAX_TOOL_PREVIEW_BYTES: usize = 48;

// Neither LSP progress text nor server-provided tool descriptions are host instructions.
fn safe_label(value: &str) -> bool {
    (1..=MAX_LABEL_BYTES).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+#".contains(&b))
}

fn safe_tool_name(value: &str) -> bool {
    (1..=MAX_TOOL_PREVIEW_BYTES).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+#".contains(&b))
}

fn short_mcp_tool_name<'a>(server_id: &str, exposed_name: &'a str) -> &'a str {
    let Some(rest) = exposed_name.strip_prefix("mcp__") else {
        return exposed_name;
    };
    if let Some(after_server) = rest.strip_prefix(server_id)
        && let Some(short) = after_server.strip_prefix("__")
        && !short.is_empty()
    {
        return short;
    }
    if let Some((_, short)) = rest.split_once("__")
        && !short.is_empty()
    {
        return short;
    }
    rest
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct McpGroupSummary {
    pub tool_count: usize,
    pub preview_tools: BTreeSet<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct McpCapabilityIndex {
    pub ready_groups: BTreeMap<String, McpGroupSummary>,
    pub starting_servers: BTreeSet<String>,
}

impl McpCapabilityIndex {
    pub(crate) fn from_program_catalog(
        entries: &[ProgramCatalogEntry],
        snapshot: Option<&ThreadMcpStateSnapshot>,
    ) -> Self {
        Self::from_group_and_names(
            entries
                .iter()
                .map(|entry| (entry.group.as_ref(), entry.declaration.definition.name())),
            snapshot,
        )
    }

    fn from_group_and_names<'a>(
        entries: impl IntoIterator<Item = (&'a str, &'a str)>,
        snapshot: Option<&ThreadMcpStateSnapshot>,
    ) -> Self {
        let mut index = Self::default();
        for (group, tool_name) in entries {
            let Some(server_id) = group.strip_prefix("mcp:") else {
                continue;
            };
            if !safe_label(server_id) {
                continue;
            }
            let summary = index.ready_groups.entry(server_id.to_owned()).or_default();
            summary.tool_count += 1;
            let short = short_mcp_tool_name(server_id, tool_name);
            if safe_tool_name(short) {
                summary.preview_tools.insert(short.to_owned());
            }
        }
        index.collect_starting(snapshot);
        index
    }

    pub(crate) fn from_lease_and_snapshot(
        lease: &McpTurnLease,
        snapshot: Option<&ThreadMcpStateSnapshot>,
    ) -> Self {
        let mut index = Self::default();
        for tool in lease.tools() {
            if !safe_label(&tool.server_id) {
                continue;
            }
            let summary = index
                .ready_groups
                .entry(tool.server_id.clone())
                .or_default();
            summary.tool_count += 1;
            if safe_tool_name(&tool.raw_name) {
                summary.preview_tools.insert(tool.raw_name.clone());
            }
        }
        index.collect_starting(snapshot);
        index
    }

    fn collect_starting(&mut self, snapshot: Option<&ThreadMcpStateSnapshot>) {
        let Some(snapshot) = snapshot else {
            return;
        };
        for server in &snapshot.servers {
            if server.lifecycle == ThreadMcpLifecycleKind::Connecting
                && safe_label(&server.id)
                && !self.ready_groups.contains_key(&server.id)
            {
                self.starting_servers.insert(server.id.clone());
            }
        }
    }

    pub(crate) fn format(&self, api_tool: &str) -> Option<String> {
        let mut lines = Vec::new();
        if !self.ready_groups.is_empty() {
            let listed = self
                .ready_groups
                .iter()
                .take(MAX_MCP_GROUPS)
                .map(|(server_id, summary)| format_mcp_group(server_id, summary))
                .collect::<Vec<_>>()
                .join(", ");
            let more = if self.ready_groups.len() > MAX_MCP_GROUPS {
                format!(" and {} more", self.ready_groups.len() - MAX_MCP_GROUPS)
            } else {
                String::new()
            };
            lines.push(format!(
                "MCP tool groups available: {listed}{more}. Inspect a group with {api_tool}."
            ));
        }
        if !self.starting_servers.is_empty() {
            let listed = self
                .starting_servers
                .iter()
                .take(MAX_MCP_GROUPS)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let more = if self.starting_servers.len() > MAX_MCP_GROUPS {
                format!(" and {} more", self.starting_servers.len() - MAX_MCP_GROUPS)
            } else {
                String::new()
            };
            lines.push(format!("MCP servers starting: {listed}{more}."));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

fn format_mcp_group(server_id: &str, summary: &McpGroupSummary) -> String {
    if summary.tool_count == 0 {
        return format!("mcp:{server_id}");
    }
    let noun = if summary.tool_count == 1 {
        "tool"
    } else {
        "tools"
    };
    if summary.preview_tools.is_empty() {
        return format!("mcp:{server_id} ({} {noun})", summary.tool_count);
    }
    let shown: Vec<&str> = summary
        .preview_tools
        .iter()
        .take(MAX_TOOLS_PREVIEW_PER_GROUP)
        .map(String::as_str)
        .collect();
    let ellipsis = if summary.tool_count > shown.len() {
        ", ..."
    } else {
        ""
    };
    format!(
        "mcp:{server_id} ({} {noun}: {}{ellipsis})",
        summary.tool_count,
        shown.join(", ")
    )
}

pub(crate) async fn query_lsp_languages(lease: &LspWorkspaceLease) -> BTreeMap<String, bool> {
    let mut languages = BTreeMap::new();
    for (provider, activity) in lease.query_providers().await {
        for language in provider
            .language_ids
            .into_iter()
            .filter(|id| safe_label(id))
        {
            *languages.entry(language).or_insert(false) |= activity == LspActivityKind::Idle;
        }
    }
    languages
}

pub(crate) fn update_ready_lsp_languages(
    languages: &BTreeMap<String, bool>,
    retained: &mut BTreeSet<String>,
) -> BTreeSet<String> {
    let ready: BTreeSet<String> = languages
        .iter()
        .filter_map(|(language, idle)| {
            (*idle || retained.contains(language)).then_some(language.clone())
        })
        .take(MAX_LSP_LABELS)
        .collect();
    *retained = ready.clone();
    ready
}

pub(crate) fn format_acp_capability_index(
    mcp: &McpCapabilityIndex,
    ready_lsp_languages: &BTreeSet<String>,
) -> Option<String> {
    let mut sections = Vec::new();
    if let Some(mcp_text) = mcp.format("anywork_api") {
        sections.push(mcp_text);
    }
    if !ready_lsp_languages.is_empty() {
        let langs = ready_lsp_languages
            .iter()
            .take(MAX_LSP_LABELS)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        sections.push(format!(
            r#"LSP available for {langs}. For code navigation, prefer lsp_query over repeated text searches (inspect via anywork_api with {{"ids":["lsp_query"]}})."#
        ));
    }
    (!sections.is_empty()).then(|| sections.join("\n"))
}

pub(super) async fn refresh(request: &ContextPreparationRequest, facts: &mut Vec<RuntimeFact>) {
    let Some(binding) = request.runtime_binding::<ToolBinding>() else {
        return;
    };
    if !request.has_tool("api") || !binding.authorization.is_active() {
        return;
    }
    let lease = binding.lsp_lease.as_ref().filter(|_| {
        request.has_tool("lsp_query")
            && !binding.workspace_unavailable
            && binding.workspace_authorization.is_active()
    });
    let languages = match lease {
        Some(lease) => query_lsp_languages(lease).await,
        None => BTreeMap::new(),
    };

    // Revocation can race the progress read. Recheck grants before publishing any hint.
    if !binding.authorization.is_active() {
        return;
    }
    let mcp_snapshot = binding
        .mcp_owner
        .as_ref()
        .and_then(std::sync::Weak::upgrade)
        .map(|owner| owner.current_snapshot());
    let mcp_index =
        McpCapabilityIndex::from_program_catalog(request.program_catalog(), mcp_snapshot.as_ref());
    if let Some(text) = mcp_index.format("api") {
        facts.push(crate::agent_host::tools::runtime_text_fact(MCP, text));
    }
    if binding.workspace_unavailable || !binding.workspace_authorization.is_active() {
        return;
    }
    if request.has_tool("skill_view") && !binding.added_skills.is_empty() {
        facts.push(crate::agent_host::tools::runtime_text_fact(
            SKILLS,
            format!(
                "Additional skills available via skill_view: {}.",
                binding.added_skills.join(", ")
            ),
        ));
    }
    let previous = request
        .current_facts
        .iter()
        .find(|fact| fact.source_id == LSP);
    if lease.is_some_and(|lease| !lease.is_closed())
        && let Some(fact) = language_fact(languages, previous)
    {
        facts.push(fact);
    }
}

fn language_fact(
    languages: BTreeMap<String, bool>,
    previous: Option<&RuntimeFact>,
) -> Option<RuntimeFact> {
    let mut content: Vec<_> = languages
        .into_iter()
        .filter_map(|(language, idle)| {
            let entry = ContextContent::Text {
                text: format!("LSP available for {language}.\n").into(),
            };
            // First delivery waits for all concurrent work on a provider to finish. Later
            // incremental indexing doesn't revoke a tool. Some servers never report progress.
            (idle || previous.is_some_and(|fact| fact.content.contains(&entry))).then_some(entry)
        })
        .take(MAX_LSP_LABELS)
        .collect();
    if content.is_empty() {
        return None;
    }
    content.push(ContextContent::Text {
        text: r#"For code navigation, prefer lsp_query over repeated text searches. Send {"ids":["lsp_query"]} to the top-level api tool outside run_code."#.into(),
    });
    Some(RuntimeFact {
        source_id: LSP.into(),
        content,
    })
}

/// Derive additions while both frozen catalogs are available. The candidate's selection
/// becomes visible only with its binding. A new or incomplete catalog has no reliable diff.
pub(crate) fn added_skills(
    previous: Option<&SkillCatalog>,
    current: Option<&SkillCatalog>,
    retained: &[String],
) -> Arc<[String]> {
    let (Some(previous), Some(current)) = (previous, current) else {
        return Arc::default();
    };
    if !previous.complete || !current.complete || previous.project_dir != current.project_dir {
        return Arc::default();
    }
    let names = |catalog: &SkillCatalog| {
        catalog
            .skills
            .iter()
            .filter(|skill| skill.invocation.model_invocable && safe_label(&skill.name))
            .map(|skill| skill.name.to_ascii_lowercase())
            .collect::<BTreeSet<_>>()
    };
    let old = names(previous);
    let now = names(current);
    // New arrivals take priority. Ordinary catalog refreshes retain the same order.
    now.difference(&old)
        .chain(
            retained
                .iter()
                .filter(|id| now.contains(*id) && old.contains(*id)),
        )
        .take(MAX_SKILL_LABELS)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{McpEffectiveSource, McpExecutionLocation, McpScope, ThreadMcpServerState};

    fn server_state(id: &str, lifecycle: ThreadMcpLifecycleKind) -> ThreadMcpServerState {
        ThreadMcpServerState {
            id: id.to_owned(),
            effective_source: McpEffectiveSource::HostServer,
            execution_location: McpExecutionLocation::HostLocal,
            transport: "stdio".into(),
            endpoint_summary: "demo".into(),
            built_in: false,
            lifecycle,
            tool_count: Some(0),
            message: None,
            last_checked_at: None,
        }
    }

    #[test]
    fn readiness_waits_for_idle_and_keeps_only_still_available_languages() {
        let busy = BTreeMap::from([("rust".to_owned(), false)]);
        assert!(language_fact(busy.clone(), None).is_none());
        let ready =
            language_fact(BTreeMap::from([("rust".into(), true)]), None).expect("idle provider");
        assert_eq!(
            language_fact(busy.clone(), Some(&ready)).as_ref(),
            Some(&ready)
        );
        assert!(language_fact(BTreeMap::new(), Some(&ready)).is_none());
        let changed = language_fact(BTreeMap::from([("dart".into(), true)]), Some(&ready))
            .expect("other provider");
        assert!(!changed.content.contains(&ready.content[0]));
        assert!(language_fact(busy, Some(&changed)).is_none());
    }

    #[test]
    fn mcp_capability_index_is_bounded_sanitized_and_includes_tool_previews_and_starting_servers() {
        let invalid_entries = [
            ("mcp", "refresh_mcp"),
            ("lsp", "lsp_query"),
            ("mcp:", "mcp____bad"),
            ("mcp:a\nnew", "mcp__a__tool"),
            ("mcp:<xml>", "mcp__xml__tool"),
        ];
        assert!(
            McpCapabilityIndex::from_group_and_names(invalid_entries, None)
                .format("api")
                .is_none()
        );

        let dart_entries: Vec<(String, String)> = [
            "analyze_files",
            "dtd",
            "flutter_driver_command",
            "get_runtime_errors",
            "hot_reload",
            "hot_restart",
            "lsp",
            "pub",
            "roots",
            "widget_inspector",
        ]
        .into_iter()
        .map(|tool| ("mcp:dart".to_owned(), format!("mcp__dart__{tool}")))
        .collect();
        let snapshot = ThreadMcpStateSnapshot {
            thread_id: "t-1".into(),
            scope: McpScope::Host,
            generation: 1,
            active: true,
            servers: vec![
                server_state("dart", ThreadMcpLifecycleKind::Connecting),
                server_state("github", ThreadMcpLifecycleKind::Connecting),
                server_state("<bad>", ThreadMcpLifecycleKind::Connecting),
            ],
        };
        let index = McpCapabilityIndex::from_group_and_names(
            dart_entries.iter().map(|(g, n)| (g.as_str(), n.as_str())),
            Some(&snapshot),
        );
        let rendered = index.format("anywork_api").expect("mcp index");
        assert!(rendered.contains("MCP tool groups available: mcp:dart (10 tools: analyze_files, dtd, flutter_driver_command, get_runtime_errors, hot_reload, hot_restart, lsp, pub, ...). Inspect a group with anywork_api."), "{rendered}");
        assert!(
            rendered.contains("MCP servers starting: github."),
            "{rendered}"
        );
        assert!(!rendered.contains("starting: dart"), "{rendered}");
        assert!(!rendered.contains("<bad>"), "{rendered}");
        assert!(!rendered.contains("Private description"), "{rendered}");

        // Group cap is 16 so built-in MCPs don't crowd out custom servers.
        let many: Vec<(String, String)> = (0..18)
            .map(|i| {
                let id = format!("s{i:02}");
                (format!("mcp:{id}"), format!("mcp__{id}__ping"))
            })
            .collect();
        let capped = McpCapabilityIndex::from_group_and_names(
            many.iter().map(|(g, n)| (g.as_str(), n.as_str())),
            None,
        )
        .format("api")
        .expect("capped groups");
        assert!(capped.contains("mcp:s00 (1 tool: ping)"), "{capped}");
        assert!(capped.contains("mcp:s15 (1 tool: ping)"), "{capped}");
        assert!(capped.contains("and 2 more"), "{capped}");
        assert!(!capped.contains("mcp:s16"), "{capped}");
    }

    #[test]
    fn acp_capability_index_combines_mcp_and_ready_lsp_and_stays_empty_when_absent() {
        let empty = McpCapabilityIndex::default();
        assert!(format_acp_capability_index(&empty, &BTreeSet::new()).is_none());

        let mut retained = BTreeSet::new();
        let busy = BTreeMap::from([("dart".to_owned(), false)]);
        assert!(update_ready_lsp_languages(&busy, &mut retained).is_empty());

        let ready =
            update_ready_lsp_languages(&BTreeMap::from([("dart".into(), true)]), &mut retained);
        assert!(ready.contains("dart"));
        // Subsequent incremental indexing retains already-ready language.
        let kept = update_ready_lsp_languages(&busy, &mut retained);
        assert!(kept.contains("dart"));

        let mut mcp = McpCapabilityIndex::default();
        mcp.starting_servers.insert("dart".into());
        let text = format_acp_capability_index(&mcp, &kept).expect("combined");
        assert!(text.contains("MCP servers starting: dart."), "{text}");
        assert!(text.contains("LSP available for dart."), "{text}");
        assert!(text.contains("anywork_api"), "{text}");
    }

    #[test]
    fn skill_updates_only_include_newly_invocable_names_from_complete_catalogs()
    -> anyhow::Result<()> {
        fn catalog(names: &[&str]) -> anyhow::Result<SkillCatalog> {
            let mut skills = Vec::new();
            for name in names {
                skills.push(pl_tool::skill::validate_skill_document(
                    &format!("---\nname: {name}\ndescription: Something useful.\n---\n\nDo it.\n"),
                    Some(name),
                )?);
            }
            Ok(SkillCatalog {
                project_dir: "sample".into(),
                skills,
                warnings: Vec::new(),
                complete: true,
            })
        }
        let old = catalog(&["existing"])?;
        assert!(added_skills(None, Some(&old), &[]).is_empty());
        let mut updated = catalog(&["existing", "browser", "manual"])?;
        updated.skills[2].invocation.model_invocable = false;
        let names = added_skills(Some(&old), Some(&updated), &[]);
        assert_eq!(&*names, &["browser"]);
        assert_eq!(added_skills(Some(&updated), Some(&updated), &names), names);
        assert!(added_skills(Some(&updated), Some(&old), &names).is_empty());
        updated.complete = false;
        assert!(added_skills(Some(&old), Some(&updated), &[]).is_empty());
        Ok(())
    }
}
