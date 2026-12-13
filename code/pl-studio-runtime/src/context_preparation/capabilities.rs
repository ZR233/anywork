//! Small, model-visible availability facts, derived from this step's authorized catalog.
//! A fact does not request a step. The owner coalesces equal content and clears absent sources.
use crate::studio::thread_factory::tool_bindings::ToolBinding;
use any_agent::{
    context::ContextContent,
    thread::{RuntimeFact, context_preparation::ContextPreparationRequest},
};
use pl_lsp::runtime::LspActivityKind;
use std::collections::{BTreeMap, BTreeSet};

const LSP: &str = "studio.native.tool_sdk.lsp";
const MCP: &str = "studio.native.tool_sdk.mcp";
const MAX_LABELS: usize = 4;
const MAX_LABEL_BYTES: usize = 32;

// Neither LSP progress text nor server-provided tool descriptions are host instructions.
fn safe_label(value: &str) -> bool {
    (1..=MAX_LABEL_BYTES).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+#".contains(&b))
}

pub(super) async fn refresh(request: &ContextPreparationRequest, facts: &mut Vec<RuntimeFact>) {
    let Some(binding) = request.runtime_binding::<ToolBinding>() else {
        return;
    };
    if !binding.authorization.is_active() || !request.has_tool("api") {
        return;
    }
    let mut languages = BTreeMap::new();
    if request.has_tool("lsp_query")
        && !binding.workspace_unavailable
        && binding.workspace_authorization.is_active()
        && let Some(lease) = &binding.lsp_lease
    {
        for (provider, activity) in lease.query_providers().await {
            for language in provider
                .language_ids
                .into_iter()
                .filter(|id| safe_label(id))
            {
                let idle = languages.entry(language).or_insert(false);
                *idle |= activity == LspActivityKind::Idle;
            }
        }
        if binding.workspace_authorization.is_active() && !lease.is_closed() {
            let previous = request
                .current_facts
                .iter()
                .find(|fact| fact.source_id == LSP);
            if let Some(fact) = language_fact(languages, previous) {
                facts.push(fact);
            }
        }
    }
    let groups = request
        .program_catalog()
        .iter()
        .map(|entry| entry.group.as_ref());
    if let Some(fact) = mcp_fact(groups) {
        facts.push(fact);
    }
}

fn language_fact(
    languages: BTreeMap<String, bool>,
    previous: Option<&RuntimeFact>,
) -> Option<RuntimeFact> {
    let content: Vec<_> = languages
        .into_iter()
        .filter_map(|(language, idle)| {
            let entry = ContextContent::Text {
                text: format!("LSP available for {language}: lsp_query.\n").into(),
            };
            // First delivery waits for all concurrent work on a provider to finish. Later
            // incremental indexing doesn't revoke a tool. Some servers never report progress.
            (idle || previous.is_some_and(|fact| fact.content.contains(&entry))).then_some(entry)
        })
        .take(MAX_LABELS)
        .collect();
    (!content.is_empty()).then(|| RuntimeFact {
        source_id: LSP.into(),
        content,
    })
}

fn mcp_fact<'a>(groups: impl Iterator<Item = &'a str>) -> Option<RuntimeFact> {
    let groups: BTreeSet<_> = groups
        .filter(|group| group.strip_prefix("mcp:").is_some_and(safe_label))
        .collect();
    if groups.is_empty() {
        return None;
    }
    let listed = groups
        .iter()
        .take(MAX_LABELS)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    let more = if groups.len() > MAX_LABELS {
        ", …"
    } else {
        ""
    };
    Some(crate::agent_host::tools::runtime_text_fact(
        MCP,
        format!("MCP tool groups available: {listed}{more}. Inspect a group with api."),
    ))
}
