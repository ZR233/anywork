use crate::support;

use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, Step};
use pl_studio_runtime::{
    ChatScope, ThreadWorkspaceMode,
    history::{HistoryDemand, HistoryEventsQuery, HistoryTimelineRole},
};
use pl_studio_storage::resource_store::RESOURCE_ID_PREFIX;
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
            let store = support::config_store(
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
        names
            == [
                "discover_tools",
                "return_control_now",
                "run_code",
                "task",
                "wait"
            ],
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
        .sessions()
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
    input["input"] = format!("{directives}\nlocal r={invocation}; return {{caption=r.caption, id=r.files[1].resource.resourceId}}").into();
    support::tool_reply("run_code", call, input)
}

#[tokio::test]
async fn show_files_real_thread_cold_read_and_archive_reselection() -> Result<()> {
    const BYTES: &[u8] = b"private original file contents\n";
    const UNSELECTED: &[u8] = b"unselected original file contents\n";
    const UNAUTHORIZED: &str = "pl.studio.resource:0196a3b4-c5d6-7e8f-9a0b-1c2d3e4f5a6b";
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
                            {"kind":"workspace","path":"report-copy.md"},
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
        ],
        Vec::new(),
    )
    .await?;
    let result = async {
        std::fs::write(env.repo.join("report.txt"), BYTES)?;
        std::fs::write(env.repo.join("report-copy.md"), BYTES)?;
        std::fs::write(env.repo.join("unselected.txt"), UNSELECTED)?;
        let started = env.start(ThreadWorkspaceMode::Local, "display").await?;
        let thread = started.thread.id;
        let turn = support::completed_prompt(&env.runtime, &thread, "display")
            .await
            .context("initial show_files turn")?;
        let live_artifact = public_artifact(&env.runtime, &thread, &turn.id).await?;
        ensure!(live_artifact["caption"] == "selected files");
        let resource_id = |index: usize| -> Result<String> {
            let id = live_artifact["files"][index]["resource"]["resourceId"]
                .as_str()
                .context("display result has no resource id")?;
            let key = id
                .strip_prefix(RESOURCE_ID_PREFIX)
                .context("Studio resource prefix")?;
            let uuid = uuid::Uuid::parse_str(key)?;
            ensure!(uuid.get_version_num() == 7);
            Ok(id.to_owned())
        };
        let id = resource_id(0)?;
        let identical = resource_id(2)?;
        let unselected_id = resource_id(3)?;
        ensure!(
            id != identical,
            "distinct retention of identical bytes shares one ID"
        );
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
        std::fs::remove_file(env.repo.join("report-copy.md"))?;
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

        env.root_provider.extend_script(vec![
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
                            {"kind":"attachment","attachmentId":UNAUTHORIZED},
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
        ]);
        let revision = env
            .runtime
            .thread_snapshot(&thread)
            .await?
            .model_route
            .context("saved model route")?
            .revision;
        env.runtime
            .sessions()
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
        let archive_turn = support::completed_prompt(&env.runtime, &thread, "again")
            .await
            .context("archive reselection turn")?;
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
                .read_thread_attachment(thread, UNAUTHORIZED.into())
                .await
                .is_err()
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn desktop_reads_relative_to_document_and_keeps_copies_independent() -> Result<()> {
    use pl_studio_runtime::{DesktopAction, DesktopFileRequest};
    let env = support::Environment::new(
        vec![support::prompt_step(
            "read document",
            0,
            support::text_reply("reply", "ok"),
        )],
        Vec::new(),
    )
    .await?;
    let result = async {
        let dir = env.repo.join("manual");
        std::fs::create_dir(&dir)?;
        std::fs::write(dir.join("index.md"), "[link](notes.txt)")?;
        std::fs::write(dir.join("notes.txt"), "inside")?;
        std::fs::write(env.repo.join("notes.txt"), "root")?;
        let thread = env
            .start(ThreadWorkspaceMode::Local, "read document")
            .await?
            .thread
            .id;
        support::completed(&env, &thread, "read document").await?;
        let read = |action, path: &str, document, connection| {
            env.runtime.desktop_file(DesktopFileRequest {
                thread_id: thread.clone(),
                action,
                path: path.into(),
                document,
                connection,
                receipt: None,
            })
        };
        let doc = read(DesktopAction::Text, "manual/index.md", None, None).await?;
        let linked = |path: &str| {
            read(
                DesktopAction::Text,
                path,
                Some(doc.source.clone()),
                Some(doc.connection.clone()),
            )
        };
        assert_eq!(linked("../notes.txt").await?.bytes, b"root");
        assert!(linked("../../config.toml").await.is_err());
        assert!(linked("missing/../notes.txt").await.is_err());
        let text = read(
            DesktopAction::Text,
            "notes.txt",
            Some(doc.source),
            Some(doc.connection),
        )
        .await?;
        assert_eq!(text.bytes, b"inside");
        let stale = read(
            DesktopAction::Text,
            "notes.txt",
            None,
            Some("retired".into()),
        )
        .await
        .err()
        .context("stale connection accepted")?;
        assert_eq!(
            pl_studio_runtime::studio_error_from_anyhow(stale).code,
            pl_studio_runtime::StudioErrorCode::Conflict,
        );
        assert!(
            read(DesktopAction::Text, "../config.toml", None, None)
                .await
                .is_err()
        );
        let copy = read(DesktopAction::Copy, "notes.txt", None, None)
            .await?
            .path
            .context("Missing copy")?;
        std::fs::write(copy, "edited")?;
        assert_eq!(std::fs::read(env.repo.join("notes.txt"))?, b"root");
        assert!(env.runtime.desktop_mount_enabled()?);
        env.runtime.set_desktop_mount_enabled(false)?;
        assert!(!env.runtime.desktop_mount_enabled()?);
        Ok(())
    }
    .await;
    env.finish(result).await
}
