use std::collections::HashMap;
use std::sync::Arc;

use crate::{MessagePresentation, UserInputAnswer, UserInputResolution, UserQuestion};
use any_agent::context::OpaquePayload;
use any_agent::thread::interactions::{
    InteractionRecord, InteractionRequest, InteractionResponse, InteractionState,
};
use any_agent::thread::permissions::{PermissionRecord, PermissionState};
use any_agent::thread::{ThreadLifecycle, ThreadSnapshot};
use anyhow::{Context, Result};
use tokio::sync::Barrier;

use super::StudioRuntime;
use crate::{StudioHostKind, StudioRuntimeOptions};
use pl_studio_storage::studio_store::directory::DirectoryDelta;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn configuration_observations_pull_the_latest_committed_cut_and_close_with_the_runtime()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = crate::ConfigStore::new(
        crate::ConfigPaths::from_config_dir(temp.path()),
        crate::config::test_config_environment(),
    );
    store.save(&crate::StudioConfig::default_config()?)?;
    let runtime = StudioRuntime::initialize_acp_cli(StudioRuntimeOptions {
        studio_home: Some(temp.path().to_owned()),
        host: StudioHostKind::Cli,
        ..StudioRuntimeOptions::desktop()
    })
    .await?;
    let owner = &runtime.config_runtime;
    let before = owner.read()?;
    owner.update(before.revision, |desired| {
        let mut config = desired.clone();
        config.instructions.user = "first".into();
        Ok(config)
    })?;

    let settings = runtime.open_settings_config_observation(Default::default());
    let catalogs = runtime.open_model_catalog_observation(Default::default());
    let settings_baseline = settings.next().await?.context("settings baseline")?;
    assert_eq!(settings_baseline.stamp.revision, before.revision + 1);
    assert!(catalogs.next().await?.is_some());

    // A -> B -> A while the receiver is idle covers both commits with one complete frame.
    for value in ["second", "first"] {
        owner.update(owner.read()?.revision, |desired| {
            let mut config = desired.clone();
            config.instructions.user = value.into();
            Ok(config)
        })?;
    }
    let update = settings.next().await?.context("settings update")?;
    assert_eq!(update.stamp.revision, before.revision + 3);
    assert_eq!(
        update.value.state,
        super::settings_api::read_settings_config_state(
            &runtime.accounts.acp_accounts,
            &owner.read()?,
            &**runtime.builtin_agents(),
        )?
        .state
    );
    assert!(futures::poll!(Box::pin(settings.next())).is_pending());
    assert!(futures::poll!(Box::pin(catalogs.next())).is_pending());

    let reloaded = runtime.reload_settings(before.revision + 3).await?;
    let catalog = catalogs.next().await?.context("catalog reload")?;
    assert_eq!(catalog.value.state.value(), Some(&reloaded.catalog));
    assert!(futures::poll!(Box::pin(catalogs.next())).is_pending());
    let cancel = CancellationToken::new();
    let reopened = runtime.open_model_catalog_observation(cancel.clone());
    let baseline = reopened.next().await?.context("fresh catalog baseline")?;
    assert_eq!(baseline.stamp.revision, owner.read_catalog()?.revision);
    cancel.cancel();
    assert!(reopened.next().await?.is_none());
    let mut waiting = Box::pin(catalogs.next());
    assert!(futures::poll!(&mut waiting).is_pending());
    runtime.shutdown_runtime().await?;
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await??
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn closing_mcp_catalog_observation_preserves_execution_authority() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
        studio_home: Some(temp.path().to_owned()),
        host: StudioHostKind::Test,
        ..StudioRuntimeOptions::desktop()
    })
    .await?;
    let scope = crate::McpScope::Ssh {
        ssh_alias: "b".into(),
    };
    let cancellation = CancellationToken::new();
    let reader = runtime
        .mcp()
        .observe_catalog(scope.clone(), cancellation.clone())?;
    let baseline = reader.next().await?.context("MCP catalog baseline")?;
    assert_eq!(baseline.value.scope, scope);
    assert_eq!(baseline.stamp.revision, baseline.value.revision);

    let execution = runtime.config_runtime.resolve_thread_mcp_snapshot(
        &scope,
        temp.path(),
        temp.path(),
        None,
        false,
    )?;
    let authority_updates = runtime
        .config_runtime
        .subscribe_mcp_authority(&scope)
        .expect("loaded MCP scope");
    assert!(execution.authorization.is_active());

    cancellation.cancel();
    assert!(reader.next().await?.is_none());
    assert!(execution.authorization.is_active());
    assert!(!authority_updates.has_changed()?);
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn child_interactions_observation_tracks_projection_without_activating_child() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
        studio_home: Some(home),
        host: StudioHostKind::Test,
        ..StudioRuntimeOptions::desktop()
    })
    .await?;
    let project = runtime.open_project(&workspace).await?;
    let (root_delta, root_session, _) = DirectoryDelta::register_session(
        pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
            session_id: "interaction-root".into(),
            workspace_id: &project.id,
            title: "root",
            mode: crate::mode::ThreadModeId::auto(),
            workspace_mode: crate::ThreadWorkspaceMode::Local,
            workspace_path: workspace.to_string_lossy().into_owned(),
            role: crate::config::ROOT_AGENT_ROUTE_KEY,
        },
    );
    runtime
        .workspaces
        .directory_state
        .commit_directory(root_delta)
        .await?;
    let root_id = root_session.session_id.clone();
    let subscription = runtime
        .open_child_interactions_observation(root_id.clone(), Default::default())
        .await?;
    let empty = subscription.next().await?.context("empty baseline")?.value;
    assert_eq!(empty.host_thread_id, root_id);
    assert_eq!(empty.state.revision(), 0);
    assert!(matches!(
        &empty.state,
        crate::ObservedResource::Uninitialized(_)
    ));
    assert!(
        empty.state.value().is_none(),
        "directory registration alone cannot publish a committed empty collection"
    );

    let child_id: String = "interaction-child".into();
    runtime
        .workspaces
        .directory_state
        .commit_directory(DirectoryDelta::register_child_agent(
            pl_studio_storage::studio_store::directory::RegisteredChildAgent {
                agent_id: child_id.clone(),
                parent_agent_id: root_id.clone(),
                session_id: root_id.clone(),
                role: "executor".into(),
                title: "child".into(),
                frozen_model: None,
            },
        ))
        .await?;
    assert!(
        runtime
            .session_of(&child_id)
            .and_then(|session| session.thread(&child_id))
            .is_none()
    );
    assert!(
        runtime
            .open_child_interactions_observation(child_id.clone(), Default::default())
            .await
            .is_err(),
        "a child cannot masquerade as an interaction host"
    );

    let mut pending = ThreadSnapshot {
        commit_sequence: 1,
        lifecycle: ThreadLifecycle::Open,
        ..Default::default()
    };
    pending.interactions.insert(
        "question".into(),
        question_record(InteractionState::Pending, 1)?,
    );
    pending.interactions.insert("plan".into(), plan_record()?);
    pending
        .permissions
        .insert("approval".into(), permission_record()?);
    assert!(
        runtime
            .workspaces
            .directory_state
            .update_child_interactions(&child_id, &pending)?
    );
    let published = subscription
        .next()
        .await?
        .context("child interactions update")?
        .value;
    let pending_interactions = published.state.value().context("pending event")?;
    assert_eq!(pending_interactions.len(), 2);
    assert!(
        pending_interactions
            .iter()
            .all(|interaction| interaction.child_thread_id == child_id)
    );
    assert!(
        pending_interactions
            .iter()
            .any(|interaction| interaction.kind == crate::InteractionKind::UserInput)
    );
    assert!(
        pending_interactions
            .iter()
            .any(|interaction| { interaction.kind == crate::InteractionKind::ToolApproval })
    );
    assert!(
        runtime
            .session_of(&child_id)
            .and_then(|session| session.thread(&child_id))
            .is_none()
    );

    let reopened = runtime
        .open_child_interactions_observation(root_id.clone(), Default::default())
        .await?;
    let nonempty = reopened.next().await?.context("reopened baseline")?.value;
    assert_eq!(nonempty.state.value().context("ready baseline")?.len(), 2);
    assert_eq!(nonempty.state.revision(), published.state.revision());

    let mut resolved = pending.clone();
    resolved.commit_sequence = 2;
    resolved
        .interactions
        .insert("question".into(), question_record(resolved_state()?, 2)?);
    resolved.permissions.clear();
    assert!(
        runtime
            .workspaces
            .directory_state
            .update_child_interactions(&child_id, &resolved)?
    );
    let decided = subscription
        .next()
        .await?
        .context("child interactions update")?
        .value;
    assert!(decided.state.value().context("decision event")?.is_empty());

    let mut pending_again = pending.clone();
    pending_again.commit_sequence = 3;
    assert!(
        runtime
            .workspaces
            .directory_state
            .update_child_interactions(&child_id, &pending_again)?
    );
    let republished = subscription
        .next()
        .await?
        .context("child interactions update")?
        .value;
    assert_eq!(republished.state.value().context("pending again")?.len(), 2);

    let barrier = Arc::new(Barrier::new(3));
    let bus = runtime.workspaces.directory_state.clone();
    let newer_child = child_id.clone();
    let mut newer = resolved.clone();
    newer.commit_sequence = 4;
    let newer_barrier = barrier.clone();
    let newer_task = tokio::spawn(async move {
        newer_barrier.wait().await;
        bus.update_child_interactions(&newer_child, &newer)
    });
    let bus = runtime.workspaces.directory_state.clone();
    let stale_child = child_id.clone();
    let stale = resolved.clone();
    let stale_barrier = barrier.clone();
    let stale_task = tokio::spawn(async move {
        stale_barrier.wait().await;
        bus.update_child_interactions(&stale_child, &stale)
    });
    barrier.wait().await;
    assert!(newer_task.await??);
    assert!(!stale_task.await??);
    let current = runtime
        .workspaces
        .directory_state
        .read_child_interactions_state(&root_id);
    assert!(
        current
            .state
            .value()
            .context("current projection")?
            .is_empty()
    );
    let raced = subscription
        .next()
        .await?
        .context("child interactions update")?
        .value;
    assert!(raced.state.value().context("raced event")?.is_empty());

    let mut removable = pending.clone();
    removable.commit_sequence = 5;
    assert!(
        runtime
            .workspaces
            .directory_state
            .update_child_interactions(&child_id, &removable)?
    );
    let _ = subscription
        .next()
        .await?
        .context("child interactions update")?
        .value;
    // 成员级移除与重新注册经观察侧目录 delta 表达（归档在目录中是会话级终态）。
    runtime
        .workspaces
        .directory_state
        .apply_thread_delta(Vec::new(), vec![child_id.clone()])
        .await?;
    let removed = subscription
        .next()
        .await?
        .context("child interactions update")?
        .value;
    assert!(
        removed
            .state
            .value()
            .context("member removal event")?
            .is_empty()
    );
    assert!(removed.state.revision() > republished.state.revision());
    assert!(
        runtime
            .session_of(&child_id)
            .and_then(|session| session.thread(&child_id))
            .is_none()
    );

    let child_row = {
        let catalog = runtime.store.product().catalog();
        let agent = catalog.get_agent(&child_id).context("seeded child row")?;
        let session = catalog
            .get_session(&agent.session_id)
            .context("seeded child session")?;
        crate::studio::records::row_projection(&session, &agent)
    };
    runtime
        .workspaces
        .directory_state
        .apply_thread_delta(vec![child_row], Vec::new())
        .await?;
    let mut before_root_archive = pending;
    before_root_archive.commit_sequence = 6;
    assert!(
        runtime
            .workspaces
            .directory_state
            .update_child_interactions(&child_id, &before_root_archive)?
    );
    let restored = subscription
        .next()
        .await?
        .context("child interactions update")?
        .value;
    runtime
        .workspaces
        .directory_state
        .commit_directory(DirectoryDelta::archive_sessions(vec![root_id.clone()]))
        .await?;
    let root_archived = subscription
        .next()
        .await?
        .context("child interactions update")?
        .value;
    assert!(
        root_archived
            .state
            .value()
            .context("root archive event")?
            .is_empty()
    );
    assert!(root_archived.state.revision() > restored.state.revision());
    let retained = runtime
        .workspaces
        .directory_state
        .read_child_interactions_state(&root_id);
    assert_eq!(retained.state.revision(), root_archived.state.revision());

    runtime.shutdown_runtime().await?;
    Ok(())
}

fn question_record(state: InteractionState, revision: u64) -> Result<InteractionRecord> {
    let questions = vec![UserQuestion {
        id: "provider".into(),
        header: "Provider".into(),
        question: "Which provider should be used?".into(),
        options: None,
    }];
    Ok(InteractionRecord {
        created_at: 10,
        updated_at: 10 + i64::try_from(revision)?,
        continuation_id: None,
        request: InteractionRequest {
            id: "question".into(),
            turn_id: "turn-question".into(),
            payload: OpaquePayload::new(
                "pl.tool.user-input",
                1,
                serde_json::to_string(&questions)?,
            )?,
        },
        revision,
        state,
        extension_mutations: Vec::new(),
    })
}

fn resolved_state() -> Result<InteractionState> {
    let resolution = UserInputResolution {
        answers: HashMap::from([(
            "provider".into(),
            UserInputAnswer {
                answers: vec!["DeepSeek".into()],
            },
        )]),
    };
    Ok(InteractionState::Resolved(InteractionResponse {
        payload: OpaquePayload::new(
            "pl.studio.user-answer",
            1,
            serde_json::to_string(&resolution)?,
        )?,
        context: Vec::new(),
    }))
}

fn plan_record() -> Result<InteractionRecord> {
    let plan = "Verify the root-scoped projection.";
    let prompt = pl_studio_session::plan_confirmation::PlanConfirmationPrompt {
        question: UserQuestion {
            id: crate::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID.into(),
            header: "Plan".into(),
            question: plan.into(),
            options: None,
        },
        expected_plan_revision: 1,
        plan_hash: any_agent::context::content_hash(plan.as_bytes()),
        document_version: None,
        created_at: 10,
        presentation: MessagePresentation::Hidden,
    };
    Ok(InteractionRecord {
        created_at: 10,
        updated_at: 10,
        continuation_id: None,
        request: InteractionRequest {
            id: "plan".into(),
            turn_id: "turn-plan".into(),
            payload: OpaquePayload::new(
                crate::plan_tool::PLAN_CONFIRMATION_FORMAT,
                1,
                serde_json::to_string(&prompt)?,
            )?,
        },
        revision: 1,
        state: InteractionState::Pending,
        extension_mutations: Vec::new(),
    })
}

fn permission_record() -> Result<PermissionRecord> {
    let arguments = OpaquePayload::new("pl.tool.input", 1, r#"{"path":"/outside"}"#)?;
    Ok(PermissionRecord {
        created_at: 10,
        updated_at: 10,
        response: None,
        id: "approval".into(),
        task_id: "task-approval".into(),
        call_id: "call-approval".into(),
        turn_id: "turn-approval".into(),
        tool_id: "exec".into(),
        revision: 1,
        payload: OpaquePayload::new(
            "pl.studio.tool-approval",
            1,
            serde_json::to_string(&serde_json::json!({
                "name": "exec",
                "arguments": arguments,
                "workingDirectory": "/workspace",
            }))?,
        )?,
        state: PermissionState::Pending,
    })
}
