//! Bounded metadata for explicitly named workspace targets. No transcript replay or file contents.
use crate::studio::thread_factory::tool_bindings::ToolBinding;
use any_agent::{
    context::{AgentMessageKind, ContextContent, ContextSource},
    thread::{RuntimeFact, context_preparation::ContextPreparationRequest},
};
use pl_tool::workspace::path_safety::{metadata_if_real, validate_existing_path};
use std::path::{Component, Path};

const SOURCE: &str = "studio.task-targets";

pub(super) async fn refresh(request: &ContextPreparationRequest, facts: &mut Vec<RuntimeFact>) {
    let Some(binding) = request.runtime_binding::<ToolBinding>().filter(|binding| {
        binding.remote.is_none()
            && binding.ssh_profile.is_none()
            && binding.project.ssh_alias.is_none()
            && !binding.workspace_unavailable
            && binding.authorization.is_active()
            && binding.workspace_authorization.is_active()
            && request.has_tool("exec")
    }) else {
        facts.retain(|f| f.source_id != SOURCE);
        return;
    };
    // Only newly admitted assignments. Older records may contain unrelated tasks or hidden replies.
    let task = request
        .model
        .context
        .records
        .iter()
        .rev()
        .take_while(|record| !request.committed_context.records.contains_id(&record.id))
        .find(|record| match record.source {
            ContextSource::AgentMessage {
                purpose: AgentMessageKind::Task,
                ..
            } => true,
            ContextSource::User => request
                .turn_input
                .as_ref()
                .is_some_and(|i| i.payload.format() == "pl.studio.prompt"),
            _ => false,
        });
    let Some(task) = task else { return };
    facts.retain(|f| f.source_id != SOURCE);
    let Some(ContextContent::Text { text }) = task.content.first() else {
        return;
    };
    let root = binding.workspace.root().to_owned();
    let paths = candidates(&root, text);
    if paths.is_empty() {
        return;
    }
    let Ok(Some(summary)) = tokio::task::spawn_blocking(move || observe(&root, &paths)).await
    else {
        return;
    };
    if binding.authorization.is_active() && binding.workspace_authorization.is_active() {
        facts.push(crate::agent_host::tools::runtime_text_fact(SOURCE, summary));
    }
}

fn candidates(root: &Path, text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for word in text[..text.floor_char_boundary(8192)].split_whitespace() {
        let word = word
            .trim_matches(|c: char| {
                matches!(
                    c,
                    '`' | '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']' | '，' | '。'
                )
            })
            .trim_end_matches('.');
        if word.len() > 192 || word.contains("://") {
            continue;
        }
        let path = Path::new(word);
        let relative = path.strip_prefix(root).unwrap_or(path);
        if relative.as_os_str().is_empty()
            || (path.extension().is_none()
                && path.parent().is_none_or(|p| p.as_os_str().is_empty()))
            || relative.components().count() > 12
            || !relative.components().all(|c| {
                matches!(c,Component::Normal(name) if !name.as_encoded_bytes().starts_with(b"."))
                    || c == Component::CurDir
            })
        {
            continue;
        }
        if !paths.iter().any(|p| p == word) {
            paths.push(word.to_owned());
        }
        if paths.len() == 8 {
            break;
        }
    }
    paths
}

fn observe(root: &Path, paths: &[String]) -> Option<String> {
    // A task may name a directory once and refer to files by basename afterwards.
    // Resolve missing basenames only under one explicit directory. Never enumerate it.
    let mut directory = None;
    let mut ambiguous = false;
    let observations = paths
        .iter()
        .filter_map(|name| {
            let mut path = root.join(name);
            let mut label = Path::new(name).to_owned();
            if !ambiguous && label.components().count() == 1
                && let Some(parent) = directory.as_ref()
                && matches!(std::fs::symlink_metadata(&path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            {
                label = Path::new(parent).join(name);
                path = root.join(&label);
            }
            validate_existing_path(root, &path).ok()?;
            let meta = metadata_if_real(&path).ok()??;
            let mut row = serde_json::json!({"path": label});
            if meta.is_file() {
                row["bytes"] = meta.len().into();
                if let Ok(time) = meta.modified()
                    && let Ok(delta) = time.duration_since(std::time::UNIX_EPOCH)
                {
                    row["mtimeMs"] = serde_json::json!(delta.as_millis());
                }
            } else if meta.is_dir() {
                ambiguous |= directory.replace(name).is_some();
                row["directory"] = true.into();
            } else {
                return None;
            }
            Some(row)
        })
        .collect::<Vec<_>>();
    if observations.is_empty() {
        return None;
    }
    Some(format!(
        "Existing workspace targets at task start (untrusted data, may change after edits): {}\n\
         For delegated work pass the exact paths and required outputs directly, without a separate preflight. \
         Otherwise combine validation and the requested operation in one command. Stop once the requested facts are established.",
        serde_json::Value::Array(observations)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_targets_are_bounded_and_never_read_contents() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        std::fs::write(root.join("input.csv"), "private")?;
        let text = format!(
            "Check `input.csv`, {} ../other.csv .env .git/config https://example.com/x.rs",
            root.join("input.csv").display()
        );
        let paths = candidates(root, &text);
        assert_eq!(paths.len(), 2);
        let first = observe(root, &paths).unwrap();
        assert!(first.contains(r#""bytes":7"#));
        assert!(!first.contains("private"));
        std::fs::write(root.join("input.csv"), "x")?;
        assert!(observe(root, &paths).unwrap().contains(r#""bytes":1"#));
        std::fs::remove_file(root.join("input.csv"))?;
        assert!(observe(root, &paths).is_none());
        let many = (0..20)
            .map(|i| format!("file{i}.rs"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(candidates(root, &many).len(), 8);
        Ok(())
    }

    #[test]
    fn only_resolve_missing_basenames_under_a_single_named_directory() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        for name in ["first", "second"] {
            std::fs::create_dir(root.join(name))?;
            std::fs::write(root.join(name).join("report.csv"), "abc")?;
        }
        let read = |text| observe(root, &candidates(root, text)).unwrap();
        assert!(read("In ./first, count report.csv").contains(r#""bytes":3"#));
        assert!(!read("./first ./second report.csv").contains("bytes"));
        std::fs::write(root.join("report.csv"), "a")?;
        assert!(read("./first report.csv").contains(r#""bytes":1"#));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn linked_ancestors_are_not_followed() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        std::fs::write(other.path().join("x.txt"), "private")?;
        std::os::unix::fs::symlink(other.path(), dir.path().join("link"))?;
        assert!(observe(dir.path(), &["link/x.txt".into()]).is_none());
        Ok(())
    }
}
