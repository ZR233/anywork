//! Small, model-visible availability facts, derived from this step's authorized catalog.
//! A fact does not request a step. The owner coalesces equal content and clears absent sources.
use crate::studio::thread_factory::tool_bindings::ToolBinding;
use any_agent::{
    context::ContextContent,
    thread::{RuntimeFact, context_preparation::ContextPreparationRequest},
};
use pl_lsp::runtime::LspActivityKind;
use pl_tool::skill::SkillCatalog;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const LSP: &str = "studio.native.tool_sdk.lsp";
const MCP: &str = "studio.native.tool_sdk.mcp";
const SKILLS: &str = "studio.native.tool_sdk.skills";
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
    if !request.has_tool("api") || !binding.authorization.is_active() {
        return;
    }
    let lease = binding.lsp_lease.as_ref().filter(|_| {
        request.has_tool("lsp_query")
            && !binding.workspace_unavailable
            && binding.workspace_authorization.is_active()
    });
    let mut languages = BTreeMap::new();
    if let Some(lease) = lease {
        for (provider, activity) in lease.query_providers().await {
            for language in provider
                .language_ids
                .into_iter()
                .filter(|id| safe_label(id))
            {
                *languages.entry(language).or_insert(false) |= activity == LspActivityKind::Idle;
            }
        }
    }

    // Revocation can race the progress read. Recheck grants before publishing any hint.
    if !binding.authorization.is_active() {
        return;
    }
    if let Some(fact) = mcp_fact(
        request
            .program_catalog()
            .iter()
            .map(|entry| entry.group.as_ref()),
    ) {
        facts.push(fact);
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
        .take(MAX_LABELS)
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
        format!(" and {} more", groups.len() - MAX_LABELS)
    } else {
        String::new()
    };
    Some(crate::agent_host::tools::runtime_text_fact(
        MCP,
        format!("MCP tool groups available: {listed}{more}. Inspect a group with api."),
    ))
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
        .take(MAX_LABELS)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn mcp_groups_are_bounded_deduplicated_and_do_not_include_control_tools_or_markup() {
        assert!(mcp_fact(["mcp", "lsp", "mcp:", "mcp:a\nnew", "mcp:<xml>"].into_iter()).is_none());
        let a = mcp_fact(["mcp:b", "mcp:a", "mcp:b"].into_iter()).expect("two servers");
        let b = mcp_fact(["mcp:a", "mcp:b"].into_iter()).expect("unchanged servers");
        assert_eq!(a, b);
        let groups = mcp_fact(["mcp:f", "mcp:c", "mcp:e", "mcp:d", "mcp:a", "mcp:b"].into_iter())
            .expect("capped service groups");
        let ContextContent::Text { text } = &groups.content[0] else {
            panic!("expected a text hint")
        };
        assert!(text.contains("mcp:a, mcp:b, mcp:c, mcp:d and 2 more"));
        assert!(!text.contains("mcp:e"));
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
