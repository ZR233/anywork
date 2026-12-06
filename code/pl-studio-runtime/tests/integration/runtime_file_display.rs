use crate::support;

use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, Step};
use pl_studio_runtime::{
    ChatScope, ThreadWorkspaceMode,
    history::{HistoryDemand, HistoryEventsQuery, HistoryTimelineRole},
    resource_store::RESOURCE_ID_PREFIX,
};
use serde_json::json;

#[tokio::test]
async fn custom_tool_capable_endpoint_applies_lua_patch_without_discovery() -> Result<()> {
    patch_journey(true).await
}

#[tokio::test]
async fn function_tool_endpoint_applies_lua_patch_without_discovery() -> Result<()> {
    patch_journey(false).await
}

async fn patch_journey(custom: bool) -> Result<()> {
    const CONTENT: &str = "echo \"$HOME `pwd` $(date)\"\n";
    let patch = format!(
        "*** Begin Patch\n*** Add File: literal.sh\n+{}*** End Patch",
        CONTENT
    );
    let mut env = support::Environment::new(
        vec![
            support::prompt_step(
                "patch literal text",
                0,
                support::program_reply("apply_patch", "patch-call", json!(patch)),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "patch-call",
                "literal.sh",
                1,
                support::text_reply("patched", "patched"),
            ),
        ],
        Vec::new(),
    )
    .await?;
    let result = async {
        if custom {
            let store = pl_studio_runtime::config::ConfigStore::new(
                pl_studio_runtime::config::ConfigPaths::from_config_dir(&env.home),
            );
            let mut config = store.load()?;
            let mut model = pl_model::model::ModelDefinition::compatible(support::MODEL);
            model
                .extra
                .binding
                .set_transport(pl_model::model::ModelTransportProfile::responses_http());
            model.extra.capabilities.instruction_snapshot_overrides = true;
            model.extra.capabilities.tools.custom_tools = true;
            model.extra.capabilities.tools.freeform_tools = true;
            model.base.model_messages.instructions_template = "Lifecycle fixture model base".into();
            let mut endpoint = pl_model::protocol::providers::openai::compatible_endpoint(
                "root-fixture",
                env.root_provider.base_url(),
            );
            endpoint.tool_wire_policy = pl_model::protocol::ToolWirePolicy::NativeCustomTools;
            endpoint.apply_patch_tool_type = Some(pl_model::protocol::ApplyPatchToolType::Freeform);
            config.models.accounts.insert(
                pl_model::config::AccountId::new("root-fixture")?,
                pl_model::config::AccountConfig::from_explicit_models(endpoint, vec![model]),
            );
            store.save(&config)?;
            env.restart().await?;
        }
        let thread = env
            .start(ThreadWorkspaceMode::Local, "patch literal text")
            .await?
            .thread
            .id;
        support::completed(&env, &thread, "patch literal text").await?;
        let requests = env.root_provider.recorded();
        for request in &requests {
            assert_native_catalog(&request.body)?;
        }
        ensure!(std::fs::read_to_string(env.repo.join("literal.sh"))? == CONTENT);
        let calls = requests
            .iter()
            .flat_map(|request| request.body["input"].as_array().into_iter().flatten())
            .collect::<Vec<_>>();
        ensure!(
            !calls.iter().any(|item| item["name"] == "discover_tools"),
            "ordinary patch unexpectedly required discovery"
        );
        let call = calls
            .iter()
            .find(|item| item["name"] == "run_code" && item["call_id"] == "patch-call")
            .context("patch Program call missing from model history")?;
        let (input, output_kind) = if custom {
            ensure!(call["type"] == "custom_tool_call");
            (call["input"].clone(), "custom_tool_call_output")
        } else {
            ensure!(call["type"] == "function_call");
            let arguments: serde_json::Value = serde_json::from_str(
                call["arguments"]
                    .as_str()
                    .context("patch Program arguments")?,
            )?;
            (arguments["input"].clone(), "function_call_output")
        };
        ensure!(
            input == pl_provider_fixture::lua_program_source("apply_patch", &json!(patch)),
            "Program history did not preserve the original patch text"
        );
        ensure!(
            calls
                .iter()
                .any(|item| item["type"] == output_kind && item["call_id"] == "patch-call"),
            "Program history did not pair the original provider call with its output"
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}

fn assert_native_catalog(body: &serde_json::Value) -> Result<()> {
    let mut names = body["tools"]
        .as_array()
        .context("Responses tools")?
        .iter()
        .map(|tool| tool["name"].as_str().context("tool name"))
        .collect::<Result<Vec<_>>>()?;
    names.sort_unstable();
    ensure!(
        names == ["discover_tools", "run_code", "task"],
        "unexpected Native declarations: {names:?}"
    );
    Ok(())
}

async fn public_artifact(
    runtime: &pl_studio_runtime::StudioRuntime,
    thread: &str,
    turn: &str,
) -> Result<serde_json::Value> {
    let demand = HistoryDemand {
        max_rows: 128,
        max_bytes: 256 * 1024,
    };
    let reader = runtime
        .open_history_reader(thread, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
        .await?;
    let checked = async {
        let originals = reader
            .events_page(
                HistoryEventsQuery::Originals {
                    scope: ChatScope::conversation(None),
                },
                None,
                None,
                demand,
            )
            .await?;
        ensure!(!originals.entries.is_empty(), "history has no originals");
        for event in originals.entries {
            if event.payload_schema != pl_studio_runtime::history::EVENT_SCHEMA {
                continue;
            }
            let value: serde_json::Value = serde_json::from_str(&event.payload_json)?;
            if event.turn_id.as_deref() != Some(turn)
                || value["type"] != "tool"
                || value["data"]["invocation"]["name"] != "show_files"
            {
                continue;
            }
            ensure!(event.turn_id.as_deref() == Some(turn));
            ensure!(event.timeline_role == HistoryTimelineRole::Boundary);
            ensure!(value["data"]["invocation"]["presentationContract"] == "builtin.show_files@1");
            ensure!(value.get("receiptRef").is_none());
            ensure!(
                value["files"].is_array(),
                "typed public file result is missing"
            );
            let receipt = json!({"caption": value.get("caption"), "files": value["files"]});
            return Ok(receipt);
        }
        anyhow::bail!("completed public tool original missing")
    }
    .await;
    reader.close().await;
    checked
}

fn show_files_reply(call: &str, arguments: serde_json::Value) -> pl_provider_fixture::Reply {
    let encoded = pl_provider_fixture::RealtimeToolCall {
        item_id: call,
        call_id: call,
        name: "show_files",
        arguments: arguments.to_string(),
    }
    .program("show_files");
    let mut input: serde_json::Value = serde_json::from_str(&encoded.arguments).unwrap();
    let (directives, invocation) = input["input"]
        .as_str()
        .unwrap()
        .rsplit_once("\nreturn ")
        .unwrap();
    input["input"] = format!("{directives}\nlocal r={invocation}; return {{caption=r.caption, id=r.files[1].resource.id}}").into();
    support::tool_reply("run_code", call, input)
}

#[tokio::test]
async fn same_bytes_with_different_media_types_survive_child_close() -> Result<()> {
    const BYTES: &[u8] = b"# Same archived bytes\n";
    let report = pl_provider_fixture::ReplyStage::new();
    let mut env = support::Environment::new(
        vec![
            support::prompt_step(
                "delegate-display",
                0,
                support::spawn_reply("display-spawn", "child-display"),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "display-spawn",
                "agentId",
                1,
                support::text_reply("spawned", "display-spawned"),
            ),
            Step::agent_report(
                Protocol::ResponsesHttp,
                "child-display-done",
                2,
                support::held_reply(&report, "child-display-report"),
            ),
        ],
        vec![
            support::prompt_step(
                "child-display",
                0,
                show_files_reply(
                    "child-files",
                    json!({"caption":"same bytes", "files":[
                        {"kind":"workspace","path":"report.txt"},
                        {"kind":"workspace","path":"report.md"}
                    ]}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "child-files",
                "same bytes",
                1,
                support::text_reply("child-display-done", "child-display-done"),
            ),
        ],
    )
    .await?;
    let result = async {
        std::fs::write(env.repo.join("report.txt"), BYTES)?;
        std::fs::write(env.repo.join("report.md"), BYTES)?;
        support::git(&env.repo, &["add", "--", "report.txt", "report.md"])?;
        support::git(&env.repo, &["commit", "-m", "prepare display fixture"])?;
        let root = env
            .start(ThreadWorkspaceMode::Worktree, "delegate-display")
            .await?
            .thread
            .id;
        support::completed(&env, &root, "delegate-display").await?;
        let receipt = support::receipt(&env.root_provider, "display-spawn")?;
        let child = support::child_id(&receipt)?.to_owned();

        env.root_provider.extend_script(vec![
            support::prompt_step(
                "close-display",
                3,
                support::program_reply(
                    "close_agent",
                    "display-close",
                    json!({"target":child,"skipEvaluation":true}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "display-close",
                &child,
                4,
                support::text_reply("closed", "display-closed"),
            ),
        ]);
        support::reached(&report).await?;
        report.release();
        support::submit(&env, &root, "close-display").await?;
        ensure!(
            env.runtime.read_thread(&child).await?.status
                == pl_studio_runtime::ThreadStatus::Closed,
            "the explicit close did not reach its durable Closed state"
        );
        ensure!(
            !support::child_path(&receipt)?.exists(),
            "child worktree remains"
        );

        env.restart().await?;
        let turn = support::terminal(&env.runtime, &child, None).await?;
        ensure!(matches!(
            turn.state,
            pl_studio_runtime::TurnState::Completed(_)
        ));
        let artifact = public_artifact(&env.runtime, &child, &turn.id).await?;
        let files = artifact["files"]
            .as_array()
            .context("saved display entries")?;
        ensure!(files.len() == 2);
        let first_id = files[0]["resource"]["resourceId"]
            .as_str()
            .context("resource id")?;
        ensure!(files[1]["resource"]["resourceId"] == first_id);
        for (file, (filename, mime)) in files
            .iter()
            .zip([("report.txt", "text/plain"), ("report.md", "text/markdown")])
        {
            ensure!(file["status"] == "ready" && file["filename"] == filename);
            ensure!(file["modality"] == "file" && file["resource"]["mediaType"] == mime);
            ensure!(
                env.runtime
                    .read_thread_attachment(child.clone(), first_id.to_owned())
                    .await?
                    == BYTES
            );
        }
        Ok(())
    }
    .await;
    report.release();
    env.finish(result).await
}

#[tokio::test]
async fn show_files_real_thread_cold_read_and_archive_reselection() -> Result<()> {
    const BYTES: &[u8] = b"private original file contents\n";
    const UNSELECTED: &[u8] = b"unselected original file contents\n";
    let digest = any_agent::context::content_hash(BYTES);
    let id = format!(
        "{RESOURCE_ID_PREFIX}{}",
        digest.strip_prefix("sha256:").context("digest")?
    );
    let unselected_id = format!(
        "{RESOURCE_ID_PREFIX}{}",
        any_agent::context::content_hash(UNSELECTED)
            .strip_prefix("sha256:")
            .context("digest")?
    );
    let mut env = support::Environment::new(
        vec![
            support::prompt_step(
                "display",
                0,
                support::tool_reply(
                    "discover_tools",
                    "display-select",
                    json!({"op":"details","ids":["show_files"]}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "display-select",
                "show_files",
                1,
                show_files_reply(
                    "display-call",
                    json!({
                        "caption":"  selected files  ", "files":[
                            {"kind":"workspace","path":"report.txt"},
                            {"kind":"workspace","path":"missing.txt"},
                            {"kind":"workspace","path":"report-copy.txt"},
                            {"kind":"workspace","path":"unselected.txt"}
                        ]
                    }),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "display-call",
                "selected files",
                2,
                support::text_reply("done", "display-done"),
            ),
            support::prompt_step(
                "again",
                3,
                support::tool_reply(
                    "discover_tools",
                    "archive-select",
                    json!({"op":"details","ids":["show_files"]}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "archive-select",
                "show_files",
                4,
                support::program_reply(
                    "show_files",
                    "archive-call",
                    json!({
                        "files":[
                            {"kind":"attachment","attachmentId":id},
                            {"kind":"attachment","attachmentId":"pl.studio.resource:unreferenced"},
                            {"kind":"attachment","attachmentId":unselected_id}
                        ]
                    }),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "archive-call",
                "files",
                5,
                support::text_reply("done", "archive-done"),
            ),
        ],
        Vec::new(),
    )
    .await?;
    let result = async {
        std::fs::write(env.repo.join("report.txt"), BYTES)?;
        std::fs::write(env.repo.join("report-copy.txt"), BYTES)?;
        std::fs::write(env.repo.join("unselected.txt"), UNSELECTED)?;
        let started = env.start(ThreadWorkspaceMode::Local, "display").await?;
        let thread = started.thread.id;
        let turn = support::completed_prompt(&env.runtime, &thread, "display").await?;
        let live_artifact = public_artifact(&env.runtime, &thread, &turn.id).await?;
        ensure!(live_artifact["caption"] == "selected files");
        ensure!(live_artifact["files"][0]["resource"]["resourceId"] == id);
        ensure!(
            live_artifact["files"][1]["filename"] == "missing.txt"
                && live_artifact["files"][1]["status"] == "failed"
        );
        let requests = env.root_provider.recorded();
        for request in &requests {
            assert_native_catalog(&request.body)?;
        }
        let selection = support::receipt(&env.root_provider, "display-select")?;
        ensure!(selection["unavailableIds"] == json!([]));
        ensure!(
            selection["tools"]
                .as_array()
                .context("selected tool descriptions")?
                .iter()
                .any(|tool| {
                    tool["id"] == "show_files"
                        && tool["execution"] == "awaited"
                        && tool["call"].is_string()
                }),
            "show_files selection must describe its awaited Lua binding"
        );
        let summary = support::tool_output(&env.root_provider, "display-call")?;
        ensure!(!summary.contains(std::str::from_utf8(BYTES)?.trim()));
        ensure!(!summary.contains(&env.repo.to_string_lossy().to_string()));
        ensure!(
            !summary.contains(&unselected_id),
            "unselected resource capability reached model context"
        );

        std::fs::remove_file(env.repo.join("report.txt"))?;
        std::fs::remove_file(env.repo.join("report-copy.txt"))?;
        std::fs::remove_file(env.repo.join("unselected.txt"))?;
        let calls_before_read = env.root_provider.recorded().len();
        env.restart().await?;
        ensure!(
            public_artifact(&env.runtime, &thread, &turn.id).await? == live_artifact,
            "cold History read changed the original display artifact or author value"
        );
        ensure!(
            env.runtime
                .read_thread_attachment(thread.clone(), id.clone())
                .await?
                == BYTES
        );
        ensure!(
            env.root_provider.recorded().len() == calls_before_read,
            "cold read re-executed model/tool"
        );

        let revision = env
            .runtime
            .thread_snapshot(&thread)
            .await?
            .model_route
            .context("saved model route")?
            .revision;
        env.runtime
            .submit_prompt_command(
                thread.clone(),
                pl_studio_runtime::SubmitPromptRequest {
                    input: pl_studio_runtime::StudioPromptInput {
                        input_id: "input-again".into(),
                        text: "again".into(),
                        attachments: Vec::new(),
                    },
                    expected_model_route_revision: revision,
                },
            )
            .await?;
        let archive_turn = support::completed_prompt(&env.runtime, &thread, "again").await?;
        let requests = env.root_provider.recorded();
        for request in &requests[calls_before_read..] {
            assert_native_catalog(&request.body)?;
        }
        let archive_data = public_artifact(&env.runtime, &thread, &archive_turn.id).await?;
        ensure!(archive_data["caption"].is_null());
        ensure!(
            archive_data["files"]
                .as_array()
                .is_some_and(|files| files.len() == 3)
        );
        ensure!(archive_data["files"][0]["resource"]["resourceId"] == id);
        ensure!(archive_data["files"][1]["status"] == "failed");
        ensure!(archive_data["files"][2]["status"] == "failed");
        ensure!(
            env.runtime
                .read_thread_attachment(thread.clone(), id.clone())
                .await?
                == BYTES
        );
        ensure!(
            env.runtime
                .read_thread_attachment(thread, "pl.studio.resource:unreferenced".into())
                .await
                .is_err()
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}
