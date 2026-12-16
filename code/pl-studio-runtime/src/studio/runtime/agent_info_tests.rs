use any_agent::thread::{
    current::{RuntimeEpoch, ThreadCurrent},
    extensions::ExtensionRecord,
};
use anyhow::Context;

use super::*;
use crate::studio::runtime::thread_service::test_support::{configure, options};
use pl_studio_storage::studio_store::directory::DirectoryDelta;

#[tokio::test]
async fn agent_info_native_root_reads_resident_then_saved_instructions_without_rescan() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let project_doc = workspace.join("AGENTS.md");
    std::fs::write(&project_doc, "Original frozen project context 示例")?;
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let thread = runtime.create_thread(&project.id, "agent info").await?;
    let handle = runtime
        .session_of(&thread.id)
        .and_then(|session| session.observed_thread(&thread.id))
        .context("published root owner")?;
    let state = handle.snapshot();
    let installed = instruction::decode_snapshot(
        &state.extensions[instruction::INSTRUCTIONS_EXTENSION].payload,
    )?;
    let resident = runtime.read_thread_agent_info(&thread.id).await?;
    assert_eq!(resident.thread_id, thread.id);
    assert!(!resident.is_child);
    assert!(!resident.model_route_frozen);
    assert_eq!(
        resident.agent.as_ref().unwrap().definition_id,
        installed.agent.id
    );
    assert_eq!(
        resident.mode.as_ref().unwrap().mode_id,
        crate::mode::ThreadModeId::auto().as_str()
    );
    assert_eq!(
        resident
            .workspace
            .as_ref()
            .unwrap()
            .workspace_root
            .as_deref(),
        Some(project.path.as_str())
    );
    assert_eq!(
        resident.owner_epoch.as_deref(),
        Some(handle.runtime_epoch().to_string().as_str())
    );
    assert_eq!(resident.prompt.status, NativePromptStatus::Available);
    assert_eq!(resident.prompt.origin, Some(NativePromptOrigin::Resident));
    assert_eq!(
        resident.prompt.merged_system_prompt.as_deref(),
        Some(installed.trusted_text().as_str())
    );
    assert_eq!(
        resident.prompt.content_hash.as_deref(),
        Some(installed.trusted_content_hash().as_str())
    );
    assert_eq!(
        resident
            .prompt
            .trusted_blocks
            .iter()
            .map(|block| block.content.as_str())
            .collect::<Vec<_>>(),
        std::iter::once(&installed.base)
            .chain(&installed.developer)
            .map(|block| block.content.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        resident
            .prompt
            .user_context_blocks
            .iter()
            .map(|block| block.content.as_str())
            .collect::<Vec<_>>(),
        installed
            .user
            .iter()
            .map(|block| block.content.as_str())
            .collect::<Vec<_>>()
    );
    let document = resident
        .prompt
        .user_context_blocks
        .iter()
        .find(|block| block.kind == "projectDoc")
        .context("frozen project AGENTS.md source")?;
    assert!(
        document
            .content
            .contains("Original frozen project context 示例")
    );
    let merged = resident.prompt.merged_system_prompt.as_ref().unwrap();
    assert!(!merged.contains("Original frozen project context"));
    assert_eq!(resident.prompt.byte_count, merged.len() as u64);
    assert_eq!(resident.prompt.char_count, merged.chars().count() as u64);
    drop(handle);
    runtime.shutdown_runtime().await?;
    drop(runtime);

    std::fs::write(&project_doc, "A later edit must not replace frozen context")?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let current_path = runtime
        .store
        .product()
        .registered_session_paths(&thread.id)?
        .context_database();
    let current_bytes = std::fs::read(&current_path)?;
    let cold = runtime.read_thread_agent_info(&thread.id).await?;
    assert_eq!(cold.prompt.origin, Some(NativePromptOrigin::SavedCurrent));
    assert_eq!(
        cold.prompt,
        NativePromptInfo {
            origin: Some(NativePromptOrigin::SavedCurrent),
            ..resident.prompt
        }
    );
    assert_eq!(cold.mode, resident.mode);
    assert_eq!(cold.workspace, resident.workspace);
    assert!(runtime.session_of(&thread.id).is_none());
    assert_eq!(std::fs::read(current_path)?, current_bytes);
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn agent_info_native_child_uses_frozen_route_and_distinguishes_write_permissions()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let _provider = configure(&home).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let root = runtime.create_thread(&project.id, "parent").await?;
    let allowed = workspace.join("src").display().to_string();
    for (id, writable_paths, read_only) in [
        ("whole-project", None, false),
        ("read-only", Some(vec![]), true),
        ("sub-paths", Some(vec![allowed]), false),
    ] {
        let mut thread = Thread::placeholder(id);
        thread.workspace_id = project.id.clone();
        thread.workspace_path = project.path.clone();
        thread.parent_thread_id = Some(root.id.clone());
        thread.root_thread_id = root.id.clone();
        thread.role = "frozen-worker".into();
        let (_, agent) = crate::studio::records::directory_facts_from_thread(&thread);
        runtime
            .workspaces
            .directory_state
            .commit_directory(DirectoryDelta {
                agent_upserts: vec![agent],
                ..Default::default()
            })
            .await?;
        let profile = crate::AgentProfileSnapshot {
            profile_id: "frozen-worker".into(),
            display_name: "Frozen agent".into(),
            description: String::new(),
            when_to_use: String::new(),
            system_instructions: "Frozen profile".into(),
            account_id: "retired-account".into(),
            model_id: "frozen-model".into(),
            effort: Some("high".into()),
            source: "fixture".into(),
            revision: "profile-revision".into(),
            content_hash: "fixture-hash".into(),
            system: false,
            enabled: true,
            workspace_mode: crate::AgentWorkspaceMode::Directory,
        };
        let receipt = crate::AgentWorkspaceAssignmentSnapshot {
            mode: crate::AgentWorkspaceMode::Directory,
            project_root: project.path.clone(),
            root: project.path.clone(),
            writable_paths: writable_paths.clone(),
            worktree: None,
            review_target: None,
        };
        let mut current = ThreadCurrent::new(id.into(), RuntimeEpoch::new());
        for (key, revision, payload) in [
            (
                model_route::AGENT_PROFILE_EXTENSION,
                1,
                model_route::encode_profile(&profile)?,
            ),
            (
                workspace_receipt::EXTENSION,
                2,
                workspace_receipt::to_payload(&receipt)?,
            ),
        ] {
            current
                .state
                .extensions
                .insert(key.into(), ExtensionRecord { revision, payload });
        }
        current.state.extension_sequence = 2;
        let path = runtime
            .store
            .product()
            .session_paths(&project.id, id)?
            .legacy_current_file();
        std::fs::create_dir_all(path.parent().unwrap())?;
        let saved = serde_json::to_vec(&current)?;
        std::fs::write(&path, &saved)?;

        let info = runtime.read_thread_agent_info(id).await?;
        assert!(info.is_child);
        assert_eq!(info.parent_thread_id.as_deref(), Some(root.id.as_str()));
        assert_eq!(info.role, "frozen-worker");
        assert_eq!(
            info.agent.unwrap().display_name.as_deref(),
            Some("Frozen agent")
        );
        assert!(info.model_route_frozen);
        let route = info.model_route.unwrap();
        assert_eq!(route.account_id, "retired-account");
        assert_eq!(route.model_id, "frozen-model");
        assert_eq!(route.effort.as_deref(), Some("high"));
        assert_eq!(route.revision, 1);
        assert!(!route.available);
        let assignment = info.workspace.unwrap();
        assert_eq!(assignment.mode, "directory");
        assert_eq!(
            assignment.workspace_root.as_deref(),
            Some(project.path.as_str())
        );
        assert_eq!(assignment.writable_paths, writable_paths);
        assert_eq!(assignment.read_only_within_project, read_only);
        assert_eq!(info.prompt.status, NativePromptStatus::UnavailableCold);
        assert!(
            runtime
                .session_of(id)
                .and_then(|session| session.observed_thread(id))
                .is_none()
        );
        assert_eq!(std::fs::read(path)?, saved);
    }
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[test]
fn agent_info_native_reports_uninitialized_resident_and_missing_cold_instructions() -> Result<()> {
    let thread = Thread::placeholder("missing-instructions");
    let current = ThreadCurrent::new(thread.id.clone(), RuntimeEpoch::new());
    let cut = NativeCut {
        owner_epoch: current.saved_runtime_epoch.to_string(),
        revision: 0,
        origin: NativePromptOrigin::Resident,
        state: current.state.to_paused_snapshot(),
    };
    for (cut, expected) in [
        (Some(&cut), NativePromptStatus::NotInitialized),
        (None, NativePromptStatus::UnavailableCold),
    ] {
        let info = project_agent_info(&thread, cut, None)?;
        assert_eq!(info.prompt.status, expected);
        assert!(info.prompt.origin.is_none());
        assert!(info.prompt.merged_system_prompt.is_none());
        assert!(info.prompt.content_hash.is_none());
        assert!(info.prompt.trusted_blocks.is_empty());
        assert!(info.prompt.user_context_blocks.is_empty());
        assert!(info.latest_runtime_model.is_none());
    }
    Ok(())
}
