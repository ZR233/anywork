//! Real Core admission and History writer; only the physical command result is controlled.
use std::sync::{Arc, atomic::AtomicU64};

use any_agent::{
    context::OpaquePayload,
    control::{ProgramTiming, register_run_code},
    model::{ToolExecutionMetadata, ToolPresentationContract},
    thread::{AgentHost, external::ExternalProgram},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError, ToolExposure},
    },
};
use anyhow::{Context, Result};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use pl_studio_storage::{
    history::{HistoryDemand, HistoryLimits, HistoryStore},
    resource_store::FileResourceStore,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    models::{MemberHeadKind, WorkGroupMember},
    work_projection::{work_member_detail, work_member_page},
};

struct RecordedCommand {
    definition: ToolDefinition,
    program: bool,
}

impl Tool for RecordedCommand {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let tasks = context
            .tasks
            .ok_or_else(|| ToolError::new(std::io::Error::other("test tool authority")))?;
        if self.program {
            let request: Value = serde_json::from_str(input.content()).map_err(ToolError::new)?;
            let tool = request["tool"].as_str().unwrap_or("exec").to_owned();
            let input = match request.get("arguments") {
                Some(arguments) => OpaquePayload::new("application/json", 1, arguments.to_string())
                    .map_err(ToolError::new)?,
                None => input,
            };
            tasks
                .call_nested(tool, input, context.cancellation)
                .await
                .map_err(ToolError::new)?;
            return Ok(ToolOutput::text("command observed".into()));
        }
        let input: Value = serde_json::from_str(input.content()).map_err(ToolError::new)?;
        if !matches!(self.definition.name(), "exec" | "exec_command") {
            let output = ToolOutput::text("large retained body ".repeat(1024));
            return if input["exitCode"] == 0 {
                Ok(output)
            } else {
                Err(
                    ToolError::new(std::io::Error::other("controlled query failure"))
                        .with_output(output),
                )
            };
        }
        let domain = input["domain"]
            .as_str()
            .ok_or_else(|| ToolError::new(std::io::Error::other("missing test domain")))?;
        tasks
            .report_execution_metadata(ToolExecutionMetadata {
                requested_domain: Some(domain.into()),
                domain: domain.into(),
                transport: None,
                target_label: None,
                resolved_cwd: Some("/resolved/command".into()),
            })
            .await
            .map_err(ToolError::new)?;
        let output = ToolOutput::text("captured command output".into())
            .with_details(json!({"command":{"exitCode": input["exitCode"]}}));
        if input["exitCode"] == 0 {
            Ok(output)
        } else {
            Err(
                ToolError::new(std::io::Error::other("command exited with code 7"))
                    .with_output(output),
            )
        }
    }
}

fn registration(name: &str, program: bool) -> Result<Registration> {
    registration_with_contract(name, program, (!program).then_some("builtin.exec@3"))
}

fn registration_with_contract(
    name: &str,
    program: bool,
    contract: Option<&str>,
) -> Result<Registration> {
    let definition =
        ToolDefinition::json(name, "Controlled command result", json!({"type":"object"}))?;
    let prepared = Registration::prepare(name.into(), definition.clone(), false)?;
    let registration = prepared.attach(ToolHandle::new(RecordedCommand {
        definition,
        program,
    }));
    if program {
        Ok(register_run_code(registration, |_| {
            Ok(ProgramTiming {
                wake: Default::default(),
                timeout: None,
            })
        })?)
    } else {
        let registration = match contract {
            Some(contract) => {
                registration.with_presentation_contract(ToolPresentationContract::new(contract))
            }
            None => registration,
        };
        Ok(registration.with_exposure(ToolExposure::Program { parallel: false }))
    }
}

#[tokio::test]
async fn writer_exec_heads_preserve_targets_domains_exit_codes_and_full_details() -> Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("history.sqlite");
        let history = HistoryStore::open(&database, "exec-history", HistoryLimits::default()).await?;
        let resources = FileResourceStore::new(directory.path().join("resources"));
        let thread = AgentHost::start_external("exec-history".into())?;
        let channel = crate::native_delivery::attach_isolated_projection(
            history.clone(), resources, &thread, Arc::new(pl_studio_storage::thread_writer::HistoryChannel::new(Arc::new(AtomicU64::new(0)))), None, false, None,
        ).await?;
        let command = format!("  printf '%s\\n' '{}'  ", "完整命令".repeat(100));
        let run = async {
            thread.register_tools(vec![registration("run_code", true)?, registration("exec", false)?]).await?;
            for purpose in [Some("检查完整输出"), None] {
                for domain in ["host", "workspace"] {
                    for exit_code in [0, 7] {
                        let mut input = json!({"command":command,"domain":domain,"cwd":"input","exitCode":exit_code});
                        if let Some(purpose) = purpose {
                            input["purpose"] = json!(purpose);
                        }
                        let receipt = thread.submit_external(ExternalProgram {
                            input: OpaquePayload::new("application/json", 1, input.to_string())?,
                            client_request_id: None,
                            prompt_id: None,
                        }, CancellationToken::new()).await.with_context(|| format!("admit exec case: {input}"))?;
                        let delivery = thread.wait_task(&receipt.id, CancellationToken::new()).await
                            .with_context(|| format!("wait exec case {}: {input}", receipt.id))?;
                        anyhow::ensure!(
                            matches!(delivery.outcome, any_agent::thread::ToolOutcome::Succeeded),
                            "command-observation Program failed for {input}: {delivery:?}"
                        );
                    }
                }
            }
            thread.flush().await?;
            Ok::<_, anyhow::Error>(())
        }.await;
        let close = thread.close().await;
        let drain = channel.close_isolated("exec-history", &CancellationToken::new()).await;
        run?;
        close?;
        drain?;
        history.close().await?;

        let reader = HistoryStore::open_reader(&database, "exec-history", HistoryLimits::default()).await?;
        let verified = async {
            let page = work_member_page(&reader, None, None, None, HistoryDemand::default()).await?;
            assert!(page.next.is_none());
            let actual_heads = format!("{:?}", page.members);
            let mut cases = std::collections::BTreeSet::new();
            for head in page.members {
                let MemberHeadKind::ToolCall { tool_name, preview, status, .. } = head.kind else { continue };
                if tool_name != "exec" { continue; }
                let preview = preview.context("persisted exec head")?;
                let purpose = preview["purpose"].as_str();
                let domain = preview["domain"].as_str().with_context(|| format!("domain missing in history head: {preview}"))?;
                let exit_code = preview["exitCode"].as_i64().with_context(|| format!("exit code missing in history head: {preview}"))?;
                assert_eq!(status, if exit_code == 0 { "succeeded" } else { "failed" });
                if let Some(purpose) = purpose {
                    assert_eq!(purpose, "检查完整输出");
                    assert!(preview.get("command").is_none(), "purpose avoids a duplicate command preview");
                } else {
                    assert_eq!(preview["command"], command.chars().take(200).collect::<String>());
                    assert_eq!(preview["command"].as_str().unwrap().chars().count(), 200);
                }
                let detail = work_member_detail(&reader, head.reference.clone(), None).await?;
                let first_event = detail.start.as_ref().context("exec start stage")?.event_id.clone();
                let last_event = detail.latest.as_ref().context("exec terminal stage")?.event_id.clone();
                let mut stages = detail.stages;
                let mut next = detail.next;
                let mut cursors = std::collections::HashSet::new();
                while let Some(cursor) = next {
                    anyhow::ensure!(cursors.insert(cursor.clone()), "repeated exec detail cursor: {cursor}");
                    let page = work_member_detail(&reader, head.reference.clone(), Some(cursor)).await?;
                    assert!(
                        page.member.is_none() && page.start.is_none() && page.latest.is_none(),
                        "continuations must contain stages only: {page:?}"
                    );
                    assert!(!page.stages.is_empty(), "empty exec detail continuation: {page:?}");
                    stages.extend(page.stages);
                    next = page.next;
                }
                assert_eq!(stages.first().map(|stage| &stage.event_id), Some(&first_event));
                assert_eq!(stages.last().map(|stage| &stage.event_id), Some(&last_event));
                assert!(stages.windows(2).all(|pair| pair[0].seq < pair[1].seq), "{stages:?}");
                for stage in stages {
                    let payload: Value = serde_json::from_str(&stage.payload_json)?;
                    assert_eq!(payload["command"], command, "stage {}", stage.event_id);
                    assert_eq!(payload["domain"], domain, "stage {}", stage.event_id);
                    assert_eq!(payload["purpose"].as_str(), purpose, "stage {}", stage.event_id);
                    if let Some(execution) = payload.pointer("/data/execution").filter(|value| !value.is_null()) {
                        assert_eq!(execution["cwd"], "/resolved/command", "{payload}");
                        assert_eq!(execution["domain"], domain, "{payload}");
                        assert_eq!(payload["cwd"], "/resolved/command", "{payload}");
                    } else {
                        assert_eq!(payload["cwd"], "input", "{payload}");
                    }
                    if stage.event_id == last_event {
                        assert_eq!(payload["exitCode"], exit_code, "{payload}");
                        assert_eq!(payload["result"], "captured command output", "{payload}");
                    }
                }
                let WorkGroupMember::ToolCall { payload_json, .. } = *detail.member.context("expanded exec")? else {
                    anyhow::bail!("expected exec details");
                };
                let payload: Value = serde_json::from_str(&payload_json)?;
                assert_eq!(payload["command"], command);
                assert_eq!(payload["cwd"], "/resolved/command");
                assert_eq!(payload["domain"], domain);
                assert_eq!(payload.pointer("/data/execution/cwd"), Some(&json!("/resolved/command")), "{payload}");
                assert_eq!(payload.pointer("/data/execution/domain"), Some(&json!(domain)), "{payload}");
                assert_eq!(payload["exitCode"], exit_code, "{payload}");
                assert_eq!(payload["result"], "captured command output", "{payload}");
                cases.insert((purpose.is_some(), domain.to_owned(), exit_code));
            }
            assert_eq!(
                cases,
                std::collections::BTreeSet::from([
                    (true, "host".into(), 0),
                    (true, "host".into(), 7),
                    (true, "workspace".into(), 0),
                    (true, "workspace".into(), 7),
                    (false, "host".into(), 0),
                    (false, "host".into(), 7),
                    (false, "workspace".into(), 0),
                    (false, "workspace".into(), 7),
                ]),
                "both purposes, both domains and both exit statuses must survive the writer; actual heads: {actual_heads}"
            );
            Ok::<_, anyhow::Error>(())
        }.await;
        reader.close().await;
        verified
    }).await?
}

#[tokio::test]
async fn writer_legacy_exec_search_and_lsp_targets_are_available_in_bounded_list_heads()
-> Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("targets.sqlite");
        let history = HistoryStore::open(&database, "targets", HistoryLimits::default()).await?;
        let thread = AgentHost::start_external("targets".into())?;
        let channel = crate::native_delivery::attach_isolated_projection(
            history.clone(),
            FileResourceStore::new(directory.path().join("resources")),
            &thread,
            Arc::new(pl_studio_storage::thread_writer::HistoryChannel::new(Arc::new(AtomicU64::new(0)))),
            None,
            false,
            None,
        ).await?;
        let command = format!("cat legacy-file '{}'", "完整命令".repeat(100));
        let command_preview = command.chars().take(200).collect::<String>();
        let path = format!("/project/{}src/feed.rs", "parent/".repeat(100));
        let path_tail = path.chars().rev().take(200).collect::<Vec<_>>()
            .into_iter().rev().collect::<String>();
        let query = format!("Flutter layout {}", "界".repeat(300));
        let query_preview = query.chars().take(200).collect::<String>();
        let cases = [
            ("exec", Some("builtin.exec@2"),
                json!({"command": command, "domain":"host", "cwd":"input"}),
                json!({"command":command_preview, "domain":"host"})),
            ("deepseek_web_search", Some("builtin.deepseek_web_search@1"),
                json!({"queries":[query, "Dart semantics".repeat(100), "Widget testing".repeat(100)]}),
                json!({"query":query_preview, "queryCount":3})),
            ("lsp_query", Some("builtin.lsp_query@1"),
                json!({"operation":"workspaceSymbol", "query":"ConversationFeed", "languageId":"rust"}),
                json!({"operation":"workspaceSymbol", "query":"ConversationFeed", "languageId":"rust"})),
            ("lsp_query", Some("builtin.lsp_query@1"),
                json!({"operation":"hover", "filePath":path, "line":27, "languageId":"rust"}),
                json!({"operation":"hover", "filePath":path_tail, "line":27, "languageId":"rust"})),
            ("lsp_query", Some("builtin.lsp_query@1"),
                json!({"operation":"diagnostics", "languageId":"rust"}),
                json!({"operation":"diagnostics", "languageId":"rust"})),
            ("lsp_capabilities", Some("builtin.lsp_capabilities@1"),
                json!({"languageId":"rust"}),
                json!({"languageId":"rust"})),
        ];
        let run = async {
            for (name, contract, arguments, _) in &cases {
                thread.register_tools(vec![
                    registration("run_code", true)?,
                    registration_with_contract(name, false, *contract)?,
                ]).await?;
                for exit_code in [0, 7] {
                    let mut arguments = arguments.clone();
                    arguments["exitCode"] = json!(exit_code);
                    let request = json!({"tool":name,"arguments":arguments});
                    let receipt = thread.submit_external(ExternalProgram {
                        input: OpaquePayload::new("application/json", 1, request.to_string())?,
                        client_request_id: None,
                        prompt_id: None,
                    }, CancellationToken::new()).await.with_context(|| format!("admit {request}"))?;
                    let delivery = thread.wait_task(&receipt.id, CancellationToken::new()).await?;
                    anyhow::ensure!(
                        matches!(delivery.outcome, any_agent::thread::ToolOutcome::Succeeded),
                        "target Program failed: {request}; {delivery:?}"
                    );
                }
            }
            thread.flush().await?;
            Ok::<_, anyhow::Error>(())
        }.await;
        let close = thread.close().await;
        let drain = channel.close_isolated("targets", &CancellationToken::new()).await;
        run?;
        close?;
        drain?;
        history.close().await?;

        let reader = HistoryStore::open_reader(&database, "targets", HistoryLimits::default()).await?;
        let verified = async {
            let mut next = None;
            let mut seen_cursors = std::collections::HashSet::new();
            let mut seen = std::collections::BTreeSet::new();
            loop {
                let page = work_member_page(&reader, None, None, next, HistoryDemand {
                    max_rows:64, max_bytes:4096,
                }).await?;
                assert!(serde_json::to_vec(&page)?.len() <= 4096);
                for head in page.members {
                    let MemberHeadKind::ToolCall {
                        tool_name, presentation_contract, status, preview, ..
                    } = head.kind else { continue };
                    if tool_name == "run_code" { continue; }
                    let preview = preview.with_context(|| format!("missing target for {tool_name}"))?;
                    assert!(preview.to_string().len() <= 2048, "{preview}");
                    assert!(preview.get("queries").is_none(), "the full query list must not be copied: {preview}");
                    let index = cases.iter().position(|(name, contract, _, expected)| {
                        *name == tool_name && *contract == presentation_contract.as_deref()
                            && expected.as_object().unwrap().iter().all(|(key,value)| preview.get(key) == Some(value))
                    }).with_context(|| format!("unexpected list head: {tool_name}, {presentation_contract:?}, {preview}"))?;
                    assert!(seen.insert((index,status.clone())), "duplicate head: {index} {status}");
                    if matches!(tool_name.as_str(), "exec" | "exec_command") {
                        let detail = work_member_detail(&reader, head.reference, None).await?;
                        let WorkGroupMember::ToolCall { payload_json, .. } = *detail.member.context("legacy exec detail")? else {
                            anyhow::bail!("legacy exec did not decode");
                        };
                        let payload: Value = serde_json::from_str(&payload_json)?;
                        assert_eq!(payload["command"], command);
                    } else {
                        assert!(preview.get("result").is_none(), "{preview}");
                    }
                }
                next = page.next;
                if let Some(cursor) = &next {
                    assert!(seen_cursors.insert(cursor.clone()), "repeated list cursor {cursor}");
                } else {
                    break;
                }
            }
            let expected = (0..cases.len()).flat_map(|index| [
                (index, "succeeded".to_owned()), (index, "failed".to_owned()),
            ]).collect::<std::collections::BTreeSet<_>>();
            assert_eq!(seen, expected);
            Ok::<_, anyhow::Error>(())
        }.await;
        reader.close().await;
        verified
    }).await?
}

#[test]
fn contractless_legacy_exec_history_is_distinct_from_modern_generic_calls() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let resources = FileResourceStore::new(directory.path().join("resources"));
    let command = format!("cat legacy-file '{}'", "完整命令".repeat(100));
    for name in ["exec", "exec_command"] {
        for (status, outcome, exit_code) in [
            ("succeeded", crate::ChatTerminalOutcome::Completed, 0),
            ("failed", crate::ChatTerminalOutcome::Failed, 7),
        ] {
            let event = super::test_events::make_tool_event(
                "legacy-exec",
                "legacy-call",
                name,
                crate::history::HistoryEventKind::ToolCompleted,
                &json!({"command":command,"domain":"host","cwd":"input"}).to_string(),
                Some("original legacy output"),
                "legacy-turn",
                &resources,
            )?;
            let mut envelope: crate::history::EventPayloadEnvelope =
                serde_json::from_str(&event.payload_json)?;
            // An actual missing history contract, without passing through the
            // modern registration owner that intentionally supplies generic@1.
            envelope.meta.presentation_contract = None;
            envelope.meta.state = crate::history::HistoryEntityState::KnownTerminal { outcome };
            envelope.data["state"] = json!({"kind":status,"output":{"exitCode":exit_code}});
            envelope.head = None;
            let original_arguments = envelope.fields["arguments"].clone();
            // The existing preparation entry calls history_display_head for
            // a headless history envelope; no test-only API or tool registration.
            let mut projected = event.clone();
            crate::chat_item::prepare_product_history(&mut projected, envelope.clone())?;
            let projected: crate::history::EventPayloadEnvelope =
                serde_json::from_str(&projected.payload_json)?;
            let head = projected.head.context("legacy exec head")?;
            assert_eq!(head.status, status);
            let preview = head.preview.context("legacy exec preview")?;
            assert_eq!(
                preview["command"],
                command.chars().take(200).collect::<String>()
            );
            assert_eq!(preview["domain"], "host");
            assert_eq!(preview["exitCode"], exit_code);
            assert!(preview.get("purpose").is_none());
            assert_eq!(envelope.fields["arguments"], original_arguments);
            assert!(
                envelope.head.is_none(),
                "projection must not rewrite history"
            );

            envelope.meta.presentation_contract = Some("generic@1".into());
            let mut generic = event.clone();
            crate::chat_item::prepare_product_history(&mut generic, envelope.clone())?;
            let generic: crate::history::EventPayloadEnvelope =
                serde_json::from_str(&generic.payload_json)?;
            let generic = generic.head.context("generic head")?;
            assert_eq!(generic.status, status);
            let preview = generic.preview.context("generic exit-code preview")?;
            assert_eq!(preview["exitCode"], exit_code);
            for field in ["command", "purpose", "domain"] {
                assert!(
                    preview.get(field).is_none(),
                    "generic is not builtin: {preview}"
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn stored_status_only_heads_are_not_rebuilt_from_their_large_bodies() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("old-head.sqlite");
    let resources = FileResourceStore::new(directory.path().join("resources"));
    // Models an already-stored head from the supported migration boundary:
    // status exists, but target previews were never projected.
    let mut event = super::test_events::make_tool_event(
        "old-search",
        "old-call",
        "deepseek_web_search",
        crate::history::HistoryEventKind::ToolCompleted,
        &json!({"queries":["retained old query","second query"]}).to_string(),
        Some(&"large retained body ".repeat(1024)),
        "turn",
        &resources,
    )?;
    let mut envelope: crate::history::EventPayloadEnvelope =
        serde_json::from_str(&event.payload_json)?;
    envelope.meta.presentation_contract = Some("builtin.deepseek_web_search@1".into());
    assert!(
        envelope
            .head
            .as_ref()
            .context("old status head")?
            .preview
            .is_none()
    );
    crate::chat_item::prepare_product_history(&mut event, envelope)?;
    let history = HistoryStore::open(&database, "old-head", HistoryLimits::default()).await?;
    history.accept_batch(&[event]).await?;
    history.close().await?;
    let reader = HistoryStore::open_reader(&database, "old-head", HistoryLimits::default()).await?;
    let verified = async {
        let page = work_member_page(
            &reader,
            None,
            None,
            None,
            HistoryDemand {
                max_rows: 64,
                max_bytes: 4096,
            },
        )
        .await?;
        assert_eq!(page.members.len(), 1);
        let MemberHeadKind::ToolCall { preview, .. } = &page.members[0].kind else {
            anyhow::bail!("expected the original tool head");
        };
        assert!(
            preview.is_none(),
            "list reads must not rehydrate old targets"
        );
        assert!(serde_json::to_vec(&page)?.len() < 4096);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    reader.close().await;
    verified
}
