//! Explicitly opt-in paid acceptance. Supply an isolated Studio home with a configured account.
use super::*;
use pl_studio_runtime::{StudioRuntimeOptions, StudioSubmitPromptRequest, mode::ThreadModeId};

async fn answer(runtime: &StudioRuntime, thread: &str, input: &str) -> Result<String> {
    let InputObservation::Terminal(turn) = wait_for_input(runtime, thread, input).await? else {
        anyhow::bail!("unexpected interaction");
    };
    ensure!(
        matches!(&turn.state, TurnState::Completed(state) if state.completion() == TurnCompletion::Normal),
        "turn failed: {:?}",
        turn.state
    );
    text::final_text(runtime, &turn).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "paid real model; requires an explicit isolated profile and model"]
async fn live_context_compaction_and_reopen() -> Result<()> {
    let home = std::path::PathBuf::from(std::env::var("ANYWORK_ACCEPTANCE_HOME")?);
    let cwd = tempfile::tempdir()?;
    let options = || {
        let mut options = StudioRuntimeOptions::cli(Some(home.clone()));
        options.disable_subagents = true;
        options.skill_search.include_default_user_dir = false;
        options
    };
    let runtime = StudioRuntime::initialize(options()).await?;
    let project = runtime.open_project(cwd.path()).await?;
    let mode = ThreadModeId::auto();
    let route = ModelSelection {
        account: Some(std::env::var("ANYWORK_ACCEPTANCE_ACCOUNT")?),
        model: Some(std::env::var("ANYWORK_ACCEPTANCE_MODEL")?),
        effort: std::env::var("ANYWORK_ACCEPTANCE_EFFORT").ok(),
    }
    .resolve(&runtime, &mode)?;
    let marker = uuid::Uuid::new_v4().simple().to_string();
    let prompt = format!(
        "请记住唯一交接码 {marker}，它是后续任务必须保留的事实，摘要中也必须逐字保留。调用文件工具在当前目录创建 proof.txt，内容只写 OK。完成后只返回交接码。下面是无需保留的测试材料。\n{}",
        "实验材料可以丢弃。".repeat(1500)
    );
    let started = runtime
        .start_new_thread(StudioStartNewThreadRequest {
            workspace_id: project.id.clone(),
            title: Some("context recovery".into()),
            input: StudioPromptInput {
                session_references: Vec::new(),
                input_id: uuid::Uuid::new_v4().to_string(),
                text: prompt,
                attachments: vec![],
            },
            mode,
            route,
            service_tier: None,
            delegation_mode: None,
            delegation_preference: None,
            workspace_mode: ThreadWorkspaceMode::Local,
            worktree_base_ref: None,
            options: Default::default(),
            preparation_observer: None,
        })
        .await?
        .submission;
    let thread = started.thread_id;
    let run = async {
        let reply = answer(&runtime, &thread, &started.input_id).await?;
        ensure!(reply.contains(&marker), "first answer lost marker");
        let path = cwd.path().join("proof.txt");
        ensure!(std::fs::read_to_string(&path)?.trim() == "OK");
        std::fs::write(&path, "sealed")?;
        eprintln!("initial model answer and tool result verified ({thread})");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime
        .shutdown_runtime_for_exit(SHUTDOWN_BUDGET_MS, vec![])
        .await;
    ensure!(
        shutdown.outcome == StudioShutdownOutcome::Clean
            && shutdown.persistence == StudioPendingPersistence::Drained,
        "{shutdown:?}"
    );
    drop(runtime);
    run?;
    let paths = pl_studio_storage::paths::StudioPaths::resolve(Some(home.clone()))?
        .session_paths(&project.id, &thread)?;
    for compacted in [false, true] {
        // Check the branch actually selected by the published head before reopening.
        ensure!(
            !paths.root().join("current.json").exists(),
            "legacy checkpoint created"
        );
        let saved = pl_studio_storage::current_file::load_checkpoint(paths.root(), &thread).await?;
        let records = serde_json::to_value(&saved.state.context.records)?;
        let summary = records
            .as_array()
            .unwrap()
            .iter()
            .position(|record| record["source"]["sourceId"] == "model.compaction");
        ensure!(
            summary.is_some() == compacted,
            "unexpected compaction boundary"
        );
        if let Some(index) = summary {
            // Native checkpoints are opaque. The reopened turn below proves marker recovery.
            if !pl_model::runtime::ThreadModel::is_native_checkpoint(
                &saved.state.context.records[index],
            ) {
                ensure!(
                    records[index].to_string().contains(&marker),
                    "summary lost marker"
                );
            }
            ensure!(
                !records
                    .to_string()
                    .contains(&"实验材料可以丢弃。".repeat(100)),
                "original prompt survived compaction"
            );
        }
        let runtime = StudioRuntime::initialize(options()).await?;
        let result = async {
            let input_id = uuid::Uuid::new_v4().to_string();
            runtime
                .sessions()
                .submit_prompt(StudioSubmitPromptRequest {
                    thread_id: thread.clone(),
                    input: StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: input_id.clone(),
                        text: "不要调用工具，只返回上轮要求保留的唯一交接码。".into(),
                        attachments: vec![],
                    },
                    options: Default::default(),
                })
                .await?;
            let reply = answer(&runtime, &thread, &input_id).await?;
            ensure!(reply.contains(&marker), "recovered context lost marker");
            ensure!(
                std::fs::read_to_string(cwd.path().join("proof.txt"))? == "sealed",
                "tool repeated"
            );
            eprintln!(
                "cold resume marker and untouched tool result verified, compacted={compacted}"
            );
            if !compacted {
                runtime.compact_thread(&thread).await?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let shutdown = runtime
            .shutdown_runtime_for_exit(SHUTDOWN_BUDGET_MS, vec![])
            .await;
        ensure!(
            shutdown.outcome == StudioShutdownOutcome::Clean
                && shutdown.persistence == StudioPendingPersistence::Drained,
            "{shutdown:?}"
        );
        drop(runtime);
        result?;
    }
    Ok(())
}
