use crate::support;

use std::time::Duration;

use any_agent::thread::extensions::ExtensionRecord;
use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, Reply, ReplyStage, Step};
use pl_studio_runtime::{
    ChatAtomKind, ChatScope, StopThreadRequest, StudioRuntime, ThreadActivityKind,
    ThreadWorkspaceMode, TurnState,
    history::{HistoryDemand, HistoryEventsQuery},
    timeline::SessionMetaSnapshot,
};
use serde_json::Value;
use support::{Environment, held_reply, program_reply, prompt_step, reached};

const PROMPT: &str = "read a skill, then hold the next model response";
const CALL: &str = "live-skill-load-call";
const INTRO_CALL: &str = "live-skill-intro-call";
const APPENDIX_CALL: &str = "live-skill-appendix-call";
const INTRO: &str = "references/intro.md";
const APPENDIX: &str = "references/appendix.md";
const SKILL: &str = "visible-skill";
const SKILL_CONTENT: &str = "# Visible skill\n\nKeep this guidance in context.";
const STAGE_DEADLINE: Duration = Duration::from_secs(20);

#[tokio::test]
async fn explicit_skill_gesture_loads_once_and_survives_reopen() -> Result<()> {
    const PLAIN: &str = "Explain visible-skill and $unknown-skill";
    const DIRECT: &str = "Use $visible-skill /visible-skill $blocked-skill";
    let mut env = Box::pin(Environment::new(
        vec![
            prompt_step(PLAIN, 0, support::text_reply("ordinary", "plain")),
            prompt_step(DIRECT, 1, support::text_reply("loaded", "direct")),
        ],
        vec![],
    ))
    .await?;
    let result = Box::pin(async {
        for (name, policy, body) in [
            (SKILL, "disable-model-invocation: true", SKILL_CONTENT),
            ("blocked-skill", "user-invocable: false", "blocked sentinel"),
        ] {
            let path = env.repo.join(".agents/skills").join(name);
            std::fs::create_dir_all(&path)?;
            std::fs::write(
                path.join("SKILL.md"),
                format!(
                    "---\nname: {name}\ndescription: Explicit fixture\n{policy}\n---\n{body}\n"
                ),
            )?;
        }
        std::fs::write(
            env.repo.join("AGENTS.md"),
            "If necessary consult $visible-skill",
        )?;
        let id = Box::pin(env.start(ThreadWorkspaceMode::Local, PLAIN))
            .await?
            .thread
            .id;
        support::completed(&env, &id, PLAIN).await?;
        let turn = support::submit_turn(&env, &id, DIRECT).await?;
        let calls = env.root_provider.recorded();
        ensure!(calls.len() == 2 && calls.iter().all(|c| c.accepted));
        ensure!(!calls[0].body.to_string().contains("# Visible skill"));
        let wire = calls[1].body["input"].to_string();
        ensure!(wire.contains(DIRECT));
        ensure!(
            wire.matches("# Visible skill").count() == 1,
            "explicit user skill missing or duplicated"
        );
        ensure!(!wire.contains("blocked sentinel"));
        Box::pin(visible_skill(&env.runtime, &id, false)).await?;
        Box::pin(env.runtime.synchronize_thread_observation(&id)).await?;
        Box::pin(env.restart()).await?;
        Box::pin(visible_skill(&env.runtime, &id, false)).await?;
        let reader = env
            .runtime
            .sessions()
            .open_history_reader(&id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
            .await?;
        let page = reader
            .events_page(
                HistoryEventsQuery::Originals {
                    scope: ChatScope::conversation(None),
                },
                None,
                None,
                HistoryDemand {
                    max_rows: 128,
                    max_bytes: 256 * 1024,
                },
            )
            .await;
        reader.close().await;
        let page = page?;
        ensure!(page.next.is_none());
        let mut skills = page.entries.iter().filter(|event| {
            event
                .original
                .as_ref()
                .is_some_and(|o| o.original_kind == ChatAtomKind::Skill)
        });
        let activation = skills.next().context("missing user skill timeline item")?;
        ensure!(activation.turn_id.as_deref() == Some(turn.id.as_str()));
        ensure!(activation.payload_json.contains(SKILL) && skills.next().is_none());
        Ok(())
    })
    .await;
    Box::pin(env.finish(result)).await
}

fn gated_skill_call(stage: &ReplyStage, call: &str, args: Value) -> Reply {
    let Reply::Sse(mut events) = program_reply("skill_view", call, args) else {
        panic!("技能 Program 夹具必须返回 SSE");
    };
    let invocation = events.split_off(1);
    stage.gated(events, invocation)
}

async fn extensions_after_skill(
    env: &Environment,
    thread: &str,
    path: &str,
) -> Result<Vec<(String, ExtensionRecord)>> {
    // 供应商已收到本次工具回执并卡在下一次请求。同步公开观测后，取这次请求的真实身份，
    // 再用同一个模型尝试钉住 Current，不依赖 Program 的结果经由哪条投递路径。
    Box::pin(env.runtime.synchronize_thread_observation(thread)).await?;
    let (epoch, attempt, turn) = {
        let meta = Box::pin(env.runtime.thread_session_meta(thread)).await?;
        let activity = meta
            .activity
            .with_context(|| format!("{path} 完成后无活动模型请求"))?;
        ensure!(
            activity.kind == ThreadActivityKind::WaitingApi,
            "{path} 完成后应在等待已门控的模型请求，实际活动：{activity:?}"
        );
        let attempt = activity
            .attempt_id
            .with_context(|| format!("{path} 完成后的模型尝试没有 ID"))?;
        let turn = activity
            .turn_id
            .with_context(|| format!("{path} 完成后的模型尝试没有轮次"))?;
        (meta.owner_epoch, attempt, turn)
    };
    {
        let (_, tool, _) = Box::pin(public_tool(&env.runtime, thread, &turn, path)).await?;
        ensure!(
            tool["data"]["state"]["kind"] == "succeeded",
            "{path} 的嵌套工具原件不是成功结果：{tool}"
        );
    }

    let persistence = env
        .runtime
        .open_persistence_queue_observation(Default::default());
    tokio::time::timeout(STAGE_DEADLINE, async {
        loop {
            if let Some(saved) = Box::pin(support::find_saved(&env.home, thread)).await?
                && saved.current.saved_runtime_epoch.to_string() == epoch
                && saved.current.model_call.as_ref().is_some_and(|call| {
                    call.source_attempt_id == attempt && call.source_turn_id == turn
                })
            {
                return Ok(skill_extensions(&saved));
            }
            persistence.next().await.context("持久化通知已关闭")?;
        }
    })
    .await
    .with_context(|| {
        let queue = env.runtime.persistence_queue_snapshot();
        let state = queue.threads.iter().find(|entry| entry.thread_id == thread);
        format!("未等到读取 {path} 后模型尝试 {attempt} 的 Current（轮次 {turn}）；持久化状态：{state:?}")
    })?
}

fn skill_extensions(saved: &support::Saved) -> Vec<(String, ExtensionRecord)> {
    saved
        .current
        .state
        .extensions
        .iter()
        .filter(|(_, record)| {
            record.payload.format() == pl_tool::skill::SKILL_VIEW_EXTENSION_FORMAT
        })
        .map(|(id, record)| (id.clone(), record.clone()))
        .collect()
}

fn describe_skill_extensions(records: &[(String, ExtensionRecord)]) -> String {
    let entries = records
        .iter()
        .map(|(id, record)| {
            let file = serde_json::from_str::<Value>(record.payload.content())
                .map(|view| view["filePath"].to_string())
                .unwrap_or_else(|error| format!("回执无法解析：{error}"));
            format!("{id}: revision={}, filePath={file}", record.revision)
        })
        .collect::<Vec<_>>();
    format!("数量={}，记录={entries:?}", records.len())
}

async fn visible_skill(
    runtime: &StudioRuntime,
    thread: &str,
    active_turn: bool,
) -> Result<SessionMetaSnapshot> {
    let feed = runtime.open_conversation_feed(thread, 64).await?;
    let result = async {
        tokio::time::timeout(support::integration_test_deadline()?, async {
            loop {
                let meta = feed.session_meta_snapshot();
                if meta.active_turn.is_some() == active_turn
                    && meta.runtime.as_ref().is_some_and(|runtime| {
                        runtime
                            .active_skills
                            .iter()
                            .any(|(name, source)| name == SKILL && source == "project")
                    })
                {
                    return Ok(meta);
                }
                ensure!(
                    feed.next_event().await.is_some(),
                    "ConversationFeed closed early"
                );
            }
        })
        .await
        .context("skill activation not observed through ConversationFeed")?
    }
    .await;
    feed.close().await;
    result
}

async fn public_tool(
    runtime: &pl_studio_runtime::StudioRuntime,
    thread: &str,
    turn: &str,
    file: &str,
) -> Result<(String, Value, Vec<u8>)> {
    let demand = HistoryDemand {
        max_rows: 128,
        max_bytes: 256 * 1024,
    };
    let reader = runtime
        .sessions()
        .open_history_reader(thread, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
        .await?;
    let checked = tokio::time::timeout(STAGE_DEADLINE, async {
        let resource = format!("Resource: {file}");
        let mut cut = reader.capture().await?;
        loop {
            let mut cursor = None;
            loop {
                let originals = reader
                    .events_page(
                        HistoryEventsQuery::Originals {
                            scope: ChatScope::conversation(None),
                        },
                        Some(cut.clone()),
                        cursor.clone(),
                        demand,
                    )
                    .await?;
                for event in originals.entries {
                    if event.payload_schema != pl_studio_runtime::history::EVENT_SCHEMA {
                        continue;
                    }
                    let value: Value = serde_json::from_str(&event.payload_json)?;
                    if event.turn_id.as_deref() != Some(turn)
                        || value["type"] != "tool"
                        || value["data"]["invocation"]["name"] != "skill_view"
                    {
                        continue;
                    }
                    ensure!(event.turn_id.as_deref() == Some(turn));
                    let bytes = support::public_event_material(runtime, thread, &value["result"])
                        .await?
                        .context("original tool result")?;
                    if std::str::from_utf8(&bytes)?.lines().nth(1) == Some(resource.as_str()) {
                        return Ok((event.event_id.clone(), value, bytes));
                    }
                }
                let Some(next) = originals.next else { break };
                ensure!(
                    cursor.as_ref() != Some(&next),
                    "originals cursor did not advance"
                );
                cursor = Some(next);
            }
            cut = reader.wait_changed(cut).await?;
        }
    })
    .await
    .with_context(|| format!("未观察到 {file} 的嵌套工具原件（轮次 {turn}）"));
    reader.close().await;
    checked?
}

#[tokio::test]
async fn completed_tool_and_skill_activation_are_public_before_the_turn_is_cancelled() -> Result<()>
{
    let after_intro = ReplyStage::new();
    let after_main = ReplyStage::new();
    let after_appendix = ReplyStage::new();
    let mut env = Box::pin(Environment::new(
        vec![
            prompt_step(
                PROMPT,
                0,
                program_reply(
                    "skill_view",
                    INTRO_CALL,
                    serde_json::json!({"name": SKILL, "filePath": INTRO}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                INTRO_CALL,
                "intro content",
                1,
                gated_skill_call(&after_intro, CALL, serde_json::json!({"name": SKILL})),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                CALL,
                "# Visible skill",
                2,
                gated_skill_call(
                    &after_main,
                    APPENDIX_CALL,
                    serde_json::json!({"name": SKILL, "filePath": APPENDIX}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                APPENDIX_CALL,
                "appendix content",
                3,
                held_reply(&after_appendix, "held-after-skill"),
            ),
        ],
        vec![],
    ))
    .await?;
    // 场景与外层夹具清理分开分配，避免嵌套大查询占满测试线程栈。
    let result = Box::pin(async {
        let skill = env.repo.join(".agents/skills").join(SKILL);
        std::fs::create_dir_all(skill.join("references"))?;
        std::fs::write(skill.join(INTRO), "intro content")?;
        std::fs::write(skill.join(APPENDIX), "appendix content")?;
        let document = format!(
            "---\nname: {SKILL}\ndescription: Isolated activation fixture\n---\n\n{SKILL_CONTENT}\n"
        );
        std::fs::write(skill.join("SKILL.md"), &document)?;
        let thread_id = Box::pin(env.start(ThreadWorkspaceMode::Local, PROMPT)).await?.thread.id;
        let thread_id = thread_id.as_str();
        reached(&after_intro).await?;
        let intro_records = extensions_after_skill(&env, thread_id, INTRO).await?;
        ensure!(intro_records.is_empty(), "读取 {INTRO} 后、正文前不应有技能扩展：{}", describe_skill_extensions(&intro_records));
        after_intro.release();

        reached(&after_main).await?;
        let original = extensions_after_skill(&env, thread_id, "SKILL.md").await?;
        let [(_, main_record)] = original.as_slice() else {
            anyhow::bail!("读取 SKILL.md 后应恰有一个技能扩展：{}", describe_skill_extensions(&original));
        };
        let main_receipt = pl_tool::skill::saved_skill_document(&main_record.payload)?
            .with_context(|| format!("读取 SKILL.md 后缺少正文回执：{}", describe_skill_extensions(&original)))?;
        ensure!(
            main_receipt.name == SKILL && main_receipt.source == pl_tool::skill::SkillSourceKind::Project,
            "正文回执必须来自本项目技能 {SKILL}：{}", describe_skill_extensions(&original)
        );
        after_main.release();

        reached(&after_appendix).await?;
        let appendix_records = extensions_after_skill(&env, thread_id, APPENDIX).await?;
        ensure!(
            appendix_records == original,
            "读取 {APPENDIX} 不得改变正文扩展的 ID、revision 或 payload：读取前 {}；读取后 {}",
            describe_skill_extensions(&original), describe_skill_extensions(&appendix_records)
        );
        // 供应商门控只证明请求已推进；用户可见的激活仍须从 ConversationFeed 验证。
        let (turn_id, execution_id) = {
            let current = Box::pin(visible_skill(&env.runtime, thread_id, true)).await?;
            let turn = current.active_turn.context("original active Turn")?;
            ensure!(matches!(turn.state, TurnState::Running(_)));
            let runtime = current.runtime.context("runtime projection")?;
            let execution = runtime.execution.context("original execution")?;
            (turn.id, execution.id().to_owned())
        };
        let directory = dunce::canonicalize(&skill)?;
        let directory = directory.to_str().context("UTF-8 skill directory")?;
        let expected_output = format!("Skill: {SKILL}\nResource: SKILL.md\nSource: Directory {directory:?} on execution domain \"workspace\". Read support files through this skill view using `filePath` relative to the skill. Run bundled scripts in that domain using paths under this directory.\n\n{document}");
        let delivered = support::receipt(&env.root_provider, CALL)?;
        ensure!(
            delivered["success"] == true
                && delivered["filePath"] == "SKILL.md"
                && delivered["content"] == document,
            "Program did not return the complete skill document: {delivered}"
        );
        let (event_id, payload, output) = Box::pin(public_tool(&env.runtime, thread_id, &turn_id, "SKILL.md")).await?;
        ensure!(payload["data"]["state"]["kind"] == "succeeded");
        ensure!(output == expected_output.as_bytes());

        env.runtime
            .sessions()
            .stop_thread(
                thread_id.to_owned(),
                StopThreadRequest {
                    operation_id: "stop-held-skill-execution".into(),
                    expected_execution_id: execution_id,
                },
            )
            .await?;
        let terminal = support::completed_prompt(&env.runtime, thread_id, PROMPT).await?;
        ensure!(terminal.id == turn_id && matches!(terminal.state, TurnState::Cancelled(_)));
        after_appendix.release();

        let after = Box::pin(public_tool(&env.runtime, thread_id, &turn_id, "SKILL.md")).await?;
        ensure!(
            after.0 == event_id,
            "cancellation rewrote the tool identity"
        );
        ensure!(
            after.1 == payload,
            "cancellation rewrote the canonical tool"
        );
        ensure!(after.2 == output, "cancellation rewrote the tool result");
        Box::pin(visible_skill(&env.runtime, thread_id, false)).await?;

        Box::pin(env.runtime.synchronize_thread_observation(thread_id)).await?;
        Box::pin(env.restart()).await?;
        let restored = {
            let saved = Box::pin(support::saved(&env.home, thread_id)).await?;
            skill_extensions(&saved)
        };
        ensure!(
            restored == original,
            "冷恢复必须保留 SKILL.md 扩展的 ID、revision 和 payload：正文读取后 {}；冷恢复后 {}",
            describe_skill_extensions(&original), describe_skill_extensions(&restored)
        );
        Box::pin(visible_skill(&env.runtime, thread_id, false)).await?;

        for (call, path, body) in [(INTRO_CALL, INTRO, "intro content"), (APPENDIX_CALL, APPENDIX, "appendix content")] {
            let delivered = support::receipt(&env.root_provider, call)?;
            ensure!(delivered["success"] == true && delivered["filePath"] == path && delivered["content"] == body, "参考文件 {path} 的回执不正确：{delivered}");
            let (_, tool, preview) = Box::pin(public_tool(&env.runtime, thread_id, &turn_id, path)).await?;
            ensure!(tool["data"]["state"]["kind"] == "succeeded" && preview.ends_with(body.as_bytes()), "参考文件 {path} 的历史结果不正确");
        }
        let reader = env.runtime.sessions()
            .open_history_reader(thread_id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
            .await?;
        let page = reader.events_page(
            HistoryEventsQuery::Originals { scope: ChatScope::conversation(None) },
            None,
            None,
            HistoryDemand { max_rows: 128, max_bytes: 256 * 1024 },
        ).await;
        reader.close().await;
        let page = page?;
        ensure!(page.next.is_none(), "测试需检查完整的原始时间线");
        let activations = page.entries.iter().filter(|event| {
            event.turn_id.as_deref() == Some(turn_id.as_str())
                && event.original.as_ref().is_some_and(|original| original.original_kind == ChatAtomKind::Skill)
        }).count();
        ensure!(activations == 1, "仅 SKILL.md 可以生成一个技能时间线条目；实际数量={activations}，参考文件为 {INTRO}、{APPENDIX}");
        Ok(())
    })
    .await;
    for stage in [after_intro, after_main, after_appendix] {
        stage.release();
    }
    Box::pin(env.finish(result)).await
}
