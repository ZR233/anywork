use std::{collections::BTreeMap, fs, path::Path, sync::Arc};

use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::{ThreadError, extensions::ExtensionMutation},
    tool::{ToolOutput, opaque::ToolError},
};
use pl_agent_tool::Tool;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    invocation::WorkspaceInvocation,
    skill::{
        FileSystemSkillProvider, FrozenSkillCatalog, SkillDirectoryMapping, SkillDirectorySource,
        SkillProviderRequest, SkillRegistry, SkillResourceBase, SkillSourceKind, SkillsConfig,
        ThreadSkillKind, ThreadSkillTool, native_skill_view_effect, saved_skill_document,
    },
};

#[tokio::test]
async fn explicit_load_respects_token_boundaries_policy_and_frozen_winner() -> anyhow::Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path().join("project-skills");
    let system = workspace.path().join("system-skills");
    write_skill(
        &root.join("alpha"),
        "alpha",
        "project body",
        "disable-model-invocation: true\n",
    )?;
    write_skill(&system.join("alpha"), "alpha", "shadowed body", "")?;
    write_skill(&root.join("beta"), "beta", "second body", "")?;
    write_skill(
        &root.join("blocked"),
        "blocked",
        "blocked body",
        "user-invocable: false\n",
    )?;
    let catalog = discover(
        workspace.path(),
        vec![
            SkillDirectorySource::new(&root, SkillSourceKind::Project),
            SkillDirectorySource::new(&system, SkillSourceKind::System),
        ],
    )
    .await?;
    let load = |text| catalog.load_user_invocations(text, "turn", CancellationToken::new());
    let plain = load("alpha x$alpha /alpha/ $alpha, `$alpha` $missing /blocked").await?;
    assert!(plain.instruction.is_none() && plain.activations.is_empty());
    let direct = load("use $beta\n/alpha\t$alpha /beta").await?;
    let names: Vec<_> = direct.activations.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["beta", "alpha"]);
    let body = direct.instruction.expect("explicit documents");
    assert_eq!(body.matches("<skill_content ").count(), 2);
    assert_eq!(body.matches("\nproject body\n").count(), 1);
    assert_eq!(body.matches("\nsecond body\n").count(), 1);
    assert!(!body.contains("shadowed body"));
    fs::remove_file(root.join("alpha/SKILL.md"))?;
    assert!(
        load("$beta $alpha").await.is_err(),
        "do not fall back or submit a partial load"
    );
    Ok(())
}

#[tokio::test]
async fn fixed_list_and_view_keep_the_winner_while_dynamic_tools_rediscover() -> anyhow::Result<()>
{
    let workspace = tempfile::tempdir()?;
    let project = workspace.path().join("project-skills");
    let system = workspace.path().join("system-skills");
    write_skill(&system.join("shared"), "shared", "system guidance", "")?;
    write_skill(
        &system.join("hidden"),
        "hidden",
        "user only",
        "disable-model-invocation: true\n",
    )?;
    let catalog = discover(
        workspace.path(),
        vec![
            SkillDirectorySource::new(&project, SkillSourceKind::Project),
            SkillDirectorySource::new(&system, SkillSourceKind::System),
        ],
    )
    .await?;
    write_skill(&project.join("shared"), "shared", "project guidance", "")?;
    write_skill(&project.join("added"), "added", "new project guidance", "")?;

    let list = ThreadSkillKind::List;
    let view = ThreadSkillKind::View;
    for (listing, reader, source, rows) in [
        (
            ThreadSkillTool::from_catalog(catalog.clone(), list, list.declaration())?,
            ThreadSkillTool::from_catalog(catalog.clone(), view, view.declaration())?,
            "system",
            json!([{"name": "shared", "description": "system guidance"}]),
        ),
        (
            ThreadSkillTool::new(catalog.discovery_sources(), list, list.declaration()),
            ThreadSkillTool::new(catalog.discovery_sources(), view, view.declaration()),
            "project",
            json!([
                {"name": "added", "description": "new project guidance"},
                {"name": "shared", "description": "project guidance"},
            ]),
        ),
    ] {
        let result = call(&listing, json!({}), CancellationToken::new()).await?;
        let count = rows.as_array().unwrap().len();
        assert_eq!(
            result.data(),
            Some(&json!({
                "success": true, "count": count, "truncated": false, "skills": rows,
            }))
        );
        let result = call(&reader, json!({"name":"shared"}), CancellationToken::new()).await?;
        let result = result.data().unwrap();
        assert_eq!(result["skill"]["source"], source);
        assert!(
            result["content"]
                .as_str()
                .unwrap()
                .ends_with(&format!("{source} guidance\n"))
        );
        let denied = call(
            &reader,
            json!({"name": "hidden", "filePath": "references/not-for-model.md"}),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(
            denied.to_string().contains("not invocable from Model"),
            "{denied:#}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mapped_outputs_use_visible_location_but_reads_use_frozen_provider() -> anyhow::Result<()> {
    let workspace = tempfile::tempdir()?;
    let physical = workspace.path().join("physical-snapshot");
    let skill = physical.join("sample");
    write_skill(&skill, "sample", "main document", "")?;
    fs::create_dir(skill.join("references"))?;
    fs::write(
        skill.join("references/guide.md"),
        "provider reference content",
    )?;
    let catalog = discover(
        workspace.path(),
        vec![SkillDirectorySource::new(
            &physical,
            SkillSourceKind::Project,
        )],
    )
    .await?;
    let view = ThreadSkillKind::View;
    let visible = "/container/skills/sample";
    let tool = ThreadSkillTool::from_catalog(catalog, view, view.declaration())?
        .with_directory_mapping(move |_, _| {
            Ok(Some(SkillDirectoryMapping {
                path: visible.into(),
                execution_domain: "isolated".into(),
            }))
        });
    let args = json!({"name":"sample", "filePath":"references/guide.md"});
    let result = call(&tool, args.clone(), CancellationToken::new()).await?;
    let data = result.data().unwrap();
    let expected_base = json!({"kind":"directory", "path":visible});
    assert_eq!(data["resourceBase"], expected_base);
    assert_eq!(data["skill"]["resourceBase"], expected_base);
    assert_eq!(data["skill"]["providerId"], "fixture-files");
    assert_eq!(data["skill"]["source"], "project");
    assert_eq!(data["filePath"], "references/guide.md");
    assert_eq!(data["content"], "provider reference content");
    let ContextContent::Text { text } = &result.content()[0] else {
        panic!("技能必须有文本预览");
    };
    assert!(
        text.contains(&format!(
            "Directory {visible:?} on execution domain \"isolated\"."
        )),
        "{text}"
    );
    assert!(!text.contains("physical-snapshot"));
    assert!(!data.to_string().contains("physical-snapshot"));

    let extensions = BTreeMap::new();
    let reference = native_skill_view_effect(result, &extensions)?;
    assert!(reference.extension_mutations().is_empty());
    let loaded = call(
        &tool,
        json!({"name":"sample", "filePath":"."}),
        CancellationToken::new(),
    )
    .await?;
    let mut failed = loaded.data().unwrap().clone();
    failed["success"] = false.into();
    let failed = native_skill_view_effect(ToolOutput::from_data(failed, vec![]), &extensions)?;
    assert!(failed.extension_mutations().is_empty());
    let loaded = native_skill_view_effect(loaded, &extensions)?;
    let [
        ExtensionMutation::Put {
            payload,
            expected_revision: None,
            ..
        },
    ] = loaded.extension_mutations()
    else {
        panic!("成功正文必须产生一次激活扩展");
    };
    let restored = saved_skill_document(payload)?.expect("正文回执");
    assert_eq!(
        restored,
        serde_json::from_value(loaded.data().unwrap()["skill"].clone())?
    );
    assert_eq!(
        restored.resource_base,
        SkillResourceBase::Directory {
            path: visible.into()
        }
    );
    let legacy = OpaquePayload::new(payload.format(), 1, loaded.data().unwrap().to_string())?;
    assert_eq!(saved_skill_document(&legacy)?, Some(restored));
    assert!(
        serde_json::from_str::<Value>(payload.content())?
            .get("content")
            .is_none()
    );
    let unknown_version =
        OpaquePayload::new(payload.format(), payload.version() + 1, payload.content())?;
    assert!(saved_skill_document(&unknown_version).is_err());

    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let cancelled = call(&tool, args.clone(), cancellation).await.unwrap_err();
    assert!(cancelled.to_string().contains("cancelled"), "{cancelled:#}");
    tool.authorization().revoke();
    let denied = call(&tool, args, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(
        denied.source.downcast_ref::<ThreadError>(),
        Some(ThreadError::ToolPermissionRevoked),
    ));
    Ok(())
}

#[tokio::test]
async fn ambiguity_only_counts_same_rank_candidates_in_the_winning_source() -> anyhow::Result<()> {
    let workspace = tempfile::tempdir()?;
    let project = workspace.path().join("project");
    let system = workspace.path().join("system");
    for dir in [&project, &system] {
        write_skill(&dir.join("a/shared"), "shared", "first", "")?;
    }
    write_skill(&system.join("b/shared"), "shared", "shadowed duplicate", "")?;
    let sources = vec![
        SkillDirectorySource::new(&project, SkillSourceKind::Project),
        SkillDirectorySource::new(&system, SkillSourceKind::System),
    ];
    let original = discover(workspace.path(), sources.clone()).await?;
    assert_eq!(
        original.find("SHARED").unwrap().source,
        SkillSourceKind::Project
    );
    assert!(!original.is_ambiguous("SHARED"));
    write_skill(
        &project.join("b/shared"),
        "shared",
        "winning-rank duplicate",
        "",
    )?;
    let duplicate = discover(workspace.path(), sources).await?;
    assert_eq!(
        duplicate.find("SHARED").unwrap().source,
        SkillSourceKind::Project
    );
    assert!(duplicate.is_ambiguous("SHARED"));
    assert!(!duplicate.is_ambiguous("missing"));
    assert!(!original.is_ambiguous("shared"));
    Ok(())
}

#[tokio::test]
async fn incomplete_discovery_never_admits_fixed_or_dynamic_calls() -> anyhow::Result<()> {
    let workspace = tempfile::tempdir()?;
    let broken = workspace.path().join("not-a-directory");
    let valid = workspace.path().join("valid-skills");
    fs::write(&broken, "not a directory")?;
    write_skill(&valid.join("sample"), "sample", "otherwise valid", "")?;
    let catalog = discover(
        workspace.path(),
        vec![
            SkillDirectorySource::new(&broken, SkillSourceKind::Project),
            SkillDirectorySource::new(&valid, SkillSourceKind::System),
        ],
    )
    .await?;
    assert!(!catalog.snapshot().complete);
    assert!(catalog.find("sample").is_some());
    for (kind, args) in [
        (ThreadSkillKind::List, json!({})),
        (ThreadSkillKind::View, json!({"name":"sample"})),
    ] {
        let fixed =
            ThreadSkillTool::from_catalog(catalog.clone(), kind, kind.declaration()).unwrap_err();
        assert!(
            fixed
                .to_string()
                .contains("Skill directory discovery is incomplete")
        );
        let dynamic = ThreadSkillTool::new(catalog.discovery_sources(), kind, kind.declaration());
        let error = call(&dynamic, args, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Skill directory discovery is incomplete"),
            "{error:#}"
        );
    }
    Ok(())
}

async fn discover(
    workspace: &Path,
    sources: Vec<SkillDirectorySource>,
) -> anyhow::Result<Arc<FrozenSkillCatalog>> {
    let registry = SkillRegistry::new();
    let _provider = registry.register(Arc::new(FileSystemSkillProvider::from_directories(
        "fixture-files",
        sources,
    )?))?;
    let catalog = registry
        .discover(SkillProviderRequest {
            workspace_root: workspace.to_path_buf(),
            config: SkillsConfig::default(),
            system_dir: None,
            cancellation: CancellationToken::new(),
        })
        .await?;
    Ok(Arc::new(catalog))
}

fn write_skill(dir: &Path, name: &str, description: &str, extra: &str) -> anyhow::Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(
        dir.join("SKILL.md"),
        format!(
            "---\nname: {name}\ndescription: {description}\n{extra}---\n{text}\n",
            text = description
        ),
    )?;
    Ok(())
}

async fn call(
    tool: &ThreadSkillTool,
    input: Value,
    cancellation: CancellationToken,
) -> Result<ToolOutput, ToolError> {
    tool.execute(
        OpaquePayload::new("application/json", 1, input.to_string()).unwrap(),
        WorkspaceInvocation {
            owner_id: "skill-tool-fixture".into(),
            call_id: "skill-tool-call".into(),
            cancellation,
            grant: Default::default(),
            tasks: None,
        },
    )
    .await
}
