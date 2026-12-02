use crate::support;

use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, Step};
use pl_studio_runtime::{
    ChatScope, ThreadWorkspaceMode,
    history::{HistoryDemand, HistoryEventsQuery, HistoryTimelineRole, read_event_body_bytes},
    resource_store::RESOURCE_ID_PREFIX,
};
use pl_tool::file_display::saved_file_display_receipt;
use serde_json::json;

#[tokio::test]
async fn native_custom_patch_preserves_shell_text_without_discovery() -> Result<()> {
    patch_journey(true).await
}

#[tokio::test]
async fn function_projected_patch_preserves_shell_text_without_discovery() -> Result<()> {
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
                support::tool_reply("apply_patch", "patch-call", json!(patch)),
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
        ensure!(
            requests[0].body["tools"]
                .as_array()
                .context("initial tools")?
                .iter()
                .any(
                    |tool| tool["type"] == if custom { "custom" } else { "function" }
                        && tool["name"] == "apply_patch"
                )
        );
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
            .find(|item| item["name"] == "apply_patch" && item["call_id"] == "patch-call")
            .context("native patch call missing from model history")?;
        if custom {
            ensure!(
                call["type"] == "custom_tool_call" && call["input"] == patch,
                "custom patch history did not preserve the original text"
            );
        } else {
            let arguments: serde_json::Value = serde_json::from_str(
                call["arguments"]
                    .as_str()
                    .context("function patch arguments")?,
            )?;
            ensure!(
                call["type"] == "function_call" && arguments["input"] == patch,
                "function projection did not preserve the original patch text"
            );
        }
        Ok(())
    }
    .await;
    env.finish(result).await
}

async fn public_artifact(
    runtime: &pl_studio_runtime::StudioRuntime,
    thread: &str,
    turn: &str,
) -> Result<(serde_json::Value, serde_json::Value)> {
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
            if event.payload_schema != "anywork.event/1" {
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
            let bytes = read_event_body_bytes(&reader, &event, "tool.output-artifacts", None)
                .await?
                .context("file display artifact manifest")?;
            let artifacts: serde_json::Value = serde_json::from_slice(&bytes)?;
            let artifact = artifacts
                .as_array()
                .context("artifact array")?
                .iter()
                .find(|item| item.get("fileDisplay").is_some())
                .context("file display artifact")?;
            ensure!(artifact.get("payload").is_none());
            let data = artifacts
                .as_array()
                .context("artifact array")?
                .iter()
                .find_map(|item| item.get("toolData"))
                .context("author program value")?;
            return Ok((artifact.clone(), data.clone()));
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
    let invocation = input["code"]
        .as_str()
        .unwrap()
        .strip_prefix("return ")
        .unwrap();
    input["code"] =
        format!("local r={invocation}; return {{caption=r.caption, id=r.files[1].resource.id}}")
            .into();
    support::tool_reply("run_code", call, input)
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
                    json!({"ids":["show_files"]}),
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
            support::prompt_step("display", 2, support::text_reply("done", "display-done")),
            support::prompt_step(
                "again",
                3,
                support::tool_reply(
                    "discover_tools",
                    "archive-select",
                    json!({"ids":["show_files"]}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "archive-select",
                "show_files",
                4,
                support::tool_reply(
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
            support::prompt_step("again", 5, support::text_reply("done", "archive-done")),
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
        ensure!(live_artifact.1["caption"] == "selected files");
        ensure!(live_artifact.1["files"][0]["resource"]["id"] == id);
        ensure!(
            live_artifact.1["files"][1]["filename"] == "missing.txt"
                && live_artifact.1["files"][1]["status"] == "failed"
        );
        let requests = env.root_provider.recorded();
        let catalog = requests[0].body["tools"].as_array().context("catalog")?;
        ensure!(!catalog.iter().any(|tool| {
            tool["name"]
                .as_str()
                .is_some_and(|name| name.ends_with("show_files"))
        }));
        let selection = support::receipt(&env.root_provider, "display-select")?;
        ensure!(selection["unavailableIds"] == json!([]));
        ensure!(
            selection["tools"]
                .as_array()
                .context("selected tool descriptions")?
                .iter()
                .any(|tool| {
                    tool["id"] == "show_files"
                        && tool["topLevel"] == true
                        && tool["lua"]["call"].is_string()
                }),
            "show_files selection must offer both direct and Lua calls"
        );
        ensure!(!catalog.iter().any(|tool| {
            tool["name"]
                .as_str()
                .is_some_and(|name| name.ends_with("show_image"))
        }));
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
                        attachment_draft_ids: Vec::new(),
                    },
                    expected_model_route_revision: revision,
                },
            )
            .await?;
        let archive_turn = support::completed_prompt(&env.runtime, &thread, "again").await?;
        let requests = env.root_provider.recorded();
        let direct_request = requests
            .iter()
            .find(|request| {
                request.accepted
                    && request.body["input"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|item| {
                            item["type"] == "function_call_output"
                                && item["call_id"] == "archive-select"
                        })
            })
            .context("actual request after archive selection")?;
        let direct_catalog = direct_request.body["tools"]
            .as_array()
            .context("catalog after selecting show_files")?;
        ensure!(
            direct_catalog
                .iter()
                .any(|tool| tool["name"] == "show_files"),
            "selected show_files was missing from the actual model request"
        );
        let (archive_artifact, archive_data) =
            public_artifact(&env.runtime, &thread, &archive_turn.id).await?;
        let receipt =
            saved_file_display_receipt(Some(&archive_artifact))?.context("archive file receipt")?;
        ensure!(receipt.caption.is_none());
        ensure!(receipt.files.len() == 3);
        ensure!(archive_data["files"][0]["resource"]["id"] == id);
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
