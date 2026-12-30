//! Real SDK notifications and list responses through the product directory.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::acp_schema::{ContentBlock, ImageContent, ResourceLink, TextContent};
use crate::acp_transport_fixture::AcpTransportFixture as Fixture;
use crate::studio::records::AcpPeerTitle;
use crate::{
    AcpBusinessFailureKind, AcpEntryChange, AcpEntryKind, AcpOpenIntent, AcpSessionEvent,
    AcpSessionOpen, ListSessionsRequest, OpenAcpSessionRequest, ThreadMetadataObservation,
};
use pl_studio_storage::catalog::CatalogStore;

const DEADLINE: Duration = Duration::from_secs(15);

fn text(value: &str) -> ContentBlock {
    ContentBlock::Text(TextContent::new(value))
}

async fn next_title(directory: &ThreadMetadataObservation) -> Result<String> {
    timeout(DEADLINE, async {
        loop {
            let frame = directory
                .next()
                .await?
                .context("directory observation closed")?;
            if let Some(row) = frame.row {
                return Ok(row.title);
            }
        }
    })
    .await?
}

async fn open_root(fixture: &Fixture) -> Result<AcpSessionOpen> {
    let mut open = fixture.open().await?;
    Fixture::ready(&mut open).await?;
    open.completion.wait().await?;
    Ok(open)
}

#[tokio::test]
async fn acp_references_are_admitted_only_for_the_consuming_program_scope() -> Result<()> {
    let fixture = Fixture::new("composer-submit").await?;
    let result = timeout(DEADLINE, check_reference_scope(&fixture)).await;
    tokio::fs::write(fixture.home.path().join("release"), b"").await?;
    fixture.runtime.shutdown_runtime().await?;
    result?
}

async fn check_reference_scope(fixture: &Fixture) -> Result<()> {
    use any_agent::{context::OpaquePayload, thread::external::ExternalProgram};
    use tokio_util::sync::CancellationToken;

    let runtime = &fixture.runtime;
    let (_, source, _) = Box::pin(super::collaboration_tests::host(fixture, true)).await?;
    let source_id = source.thread_id.as_str().to_owned();
    let open = open_root(fixture).await?;
    let resources = composer_resources(runtime, &open.target)?;
    let owner = resources.program_owner.get().context("ACP Program owner")?;
    let mut request = crate::AcpSubmitComposerRequest {
        target: open.target.clone(),
        operation_id: "reference-only".into(),
        text: String::new(),
        attachments: vec![],
        session_references: vec![crate::SessionReference {
            thread_id: source_id.clone(),
            title: "untrusted title".into(),
            workspace_id: "untrusted project".into(),
        }],
        expected_active_run: None,
    };
    tokio::fs::write(fixture.home.path().join("mode"), "prompt-hold").await?;
    let receipt = runtime
        .acp()
        .submit_composer_request(request.clone())
        .await?;
    let query = |sequence| async move {
        let cancel = CancellationToken::new();
        let task = owner
            .submit_external(
                ExternalProgram {
                    input: OpaquePayload::text("return tools.list_session_references({})"),
                    client_request_id: None,
                    prompt_id: Some(format!("acp:{}:{sequence}", receipt.run.instance)),
                },
                cancel.clone(),
            )
            .await?;
        let delivery = owner.wait_task(&task.id, cancel).await?;
        Ok::<_, anyhow::Error>(format!(
            "{:?} {:?}",
            delivery.outcome,
            delivery.output.data()
        ))
    };
    let granted = query(receipt.run.sequence).await?;
    ensure!(
        granted.contains(&source_id) && !granted.contains("untrusted title"),
        "{granted}"
    );
    let foreign = query(receipt.run.sequence + 1).await?;
    ensure!(
        !foreign.contains(&source_id) && foreign.contains("expired ACP prompt"),
        "{foreign}"
    );
    request.session_references[0].thread_id = "different-source".into();
    ensure!(
        runtime
            .acp()
            .submit_composer_request(request)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn composer_replacement_stops_old_scope_and_publishes_one_attachment_receipt() -> Result<()> {
    use any_agent::{
        context::OpaquePayload,
        thread::{ThreadError, external::ExternalProgram},
    };
    use pl_acp::session::PromptActivity;
    use tokio_util::sync::CancellationToken;

    use crate::{AcpSubmitComposerRequest, ComposerAttachmentSource};

    let fixture = Fixture::new("composer-submit").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let mut open = open_root(&fixture).await?;
        let target = open.target.clone();
        let root = fixture.home.path();
        let resources = composer_resources(runtime, &target)?;
        let mut activity = resources.session()?.activity_changes();
        tokio::fs::write(root.join("mode"), "prompt-hold").await?;
        let first = runtime
            .acp().submit_composer(target.clone(), "first".into(), "old input".into(), vec![])
            .await?;
        timeout(DEADLINE, async {
            while !root.join("prompting").try_exists()? {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let scope = format!("acp:{}:{}", first.run.instance, first.run.sequence);
        let owner = resources.program_owner.get().context("Host MCP Program owner")?;
        let old_scope_program = || ExternalProgram {
            input: OpaquePayload::text("return 'old scope'"),
            client_request_id: None,
            prompt_id: Some(scope.clone()),
        };
        owner
            .submit_external(old_scope_program(), CancellationToken::new())
            .await?;

        let request = |id: &str| AcpSubmitComposerRequest {
            target: target.clone(),
            operation_id: id.into(),
            text: "new input".into(),
            attachments: vec![],
            session_references: Vec::new(),
            expected_active_run: Some(first.run),
        };
        assert_eq!(
            runtime
                .acp().submit_composer_request(AcpSubmitComposerRequest {
                    expected_active_run: None,
                    ..request("idle-only")
                })
                .await
                .unwrap_err()
                .kind,
            AcpBusinessFailureKind::Busy
        );

        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1, 1).write_to(&mut png, image::ImageFormat::Png)?;
        let submitted = AcpSubmitComposerRequest {
            attachments: vec![ComposerAttachmentSource::Bytes {
                filename: "replacement.png".into(),
                bytes: png.into_inner().into(),
            }],
            ..request("replacement")
        };
        let replace = runtime.acp().submit_composer_request(submitted.clone());
        let release = async {
            timeout(
                DEADLINE,
                activity.wait_for(|activity| *activity == Some(PromptActivity::Cancelling)),
            )
            .await??;
            // The peer has not even read the cancel yet and cannot have replied.
            assert_eq!(runtime.acp().session_snapshot(target.clone()).await?.active_run, Some(first.run));
            assert_eq!(
                timeout(DEADLINE, runtime.acp().submit_composer_request(request("contender")))
                    .await?
                    .unwrap_err()
                    .kind,
                AcpBusinessFailureKind::Busy
            );
            assert_eq!(tokio::fs::read_to_string(root.join("business-prompts.jsonl")).await?.lines().count(), 1);
            Ok::<_, anyhow::Error>(())
        };
        tokio::pin!(replace);
        let release_result = tokio::select! {
            result = &mut replace => anyhow::bail!("replacement settled before the old response: {result:?}"),
            result = release => result,
        };
        // Always release the held peer before a failure proceeds to shutdown.
        tokio::fs::write(root.join("mode"), "composer-submit").await?;
        tokio::fs::write(root.join("release"), b"").await?;
        release_result?;
        let receipt = timeout(DEADLINE, replace).await??;
        assert_eq!(receipt.run.sequence, first.run.sequence + 1);
        assert_eq!(receipt.operation_id, "replacement");
        let preview = receipt.submitted_presentation[0]
            .preview_attachment_id
            .as_deref()
            .context("replacement preview attachment id")?;
        let (preview, media) = runtime.store.read_attachment_bytes(&target.thread_id, preview).await?;
        assert_eq!(media, "image/png");
        let preview = image::load_from_memory(&preview)?;
        assert_eq!((preview.width(), preview.height()), (1, 1));
        assert!(matches!(
            owner.submit_external(old_scope_program(), CancellationToken::new()).await,
            Err(ThreadError::Cancelled)
        ));
        assert_eq!(runtime.acp().submit_composer_request(submitted).await?, receipt);

        let observer = open.observation.as_mut().context("original observation")?;
        let mut old_has_completed = false;
        let mut replacement_entry = None;
        let mut replacement_blocks = Vec::new();
        timeout(DEADLINE, async {
            loop {
                match observer.recv().await.context("observation ended")? {
                    AcpSessionEvent::EntryPage { changes } => {
                        for change in changes {
                            if let AcpEntryChange::Message {
                                kind: AcpEntryKind::User,
                                operation_id: Some(operation_id),
                                index,
                                part,
                                chunks,
                            } = change
                            {
                                assert!(operation_id == "first" || operation_id == "replacement");
                                if operation_id == "replacement" {
                                    assert!(old_has_completed);
                                    assert_eq!(part, 0);
                                    assert_eq!(*replacement_entry.get_or_insert(index), index);
                                    replacement_blocks.extend(chunks.into_iter().map(|chunk| chunk.content));
                                }
                            }
                        }
                    }
                    AcpSessionEvent::Completed { completed } if completed.run == first.run => {
                        old_has_completed = true;
                    }
                    AcpSessionEvent::Completed { completed } if completed.run == receipt.run => {
                        ensure!(completed.result.is_ok());
                        return Ok::<_, anyhow::Error>(());
                    }
                    _ => {}
                }
            }
        })
        .await??;
        let calls = tokio::fs::read_to_string(root.join("business-calls")).await?;
        assert_eq!(
            calls.lines().filter(|call| matches!(*call, "session/prompt" | "session/cancel")).collect::<Vec<_>>(),
            ["session/prompt", "session/cancel", "session/prompt"]
        );
        let sent = tokio::fs::read_to_string(root.join("composer-prompts")).await?;
        assert_eq!(sent.lines().count(), 1);
        let blocks: Vec<Value> = serde_json::from_str(sent.trim())?;
        let [user_text, image] = &blocks[blocks.len() - 2..] else { unreachable!() };
        assert_eq!(user_text, &json!({"type": "text", "text": "new input"}));
        assert_eq!(image["type"], "image");
        assert_eq!(image["mimeType"], "image/png");
        assert!(image.get("previewAttachmentId").is_none());
        assert_eq!(serde_json::to_value(replacement_blocks)?, json!([user_text, image]));
        Ok::<_, anyhow::Error>(())
    }
    .await;
    // Allow the real owner to close even on a failed assertion reported as an error.
    tokio::fs::write(fixture.home.path().join("release"), b"").await?;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn cancelled_composer_replacement_rolls_back_and_can_retry_same_operation() -> Result<()> {
    use crate::{AcpSubmitComposerRequest, ComposerAttachmentSource};
    use pl_acp::session::PromptActivity;

    let fixture = Fixture::new("prompt-hold").await?;
    let runtime = &fixture.runtime;
    let release = fixture.home.path().join("release");
    let outcome = async {
        let mut open = open_root(&fixture).await?;
        let target = open.target.clone();
        let resources = composer_resources(runtime, &target)?;
        let mut activity = resources.session()?.activity_changes();
        let first = runtime
            .acp().submit_composer(target.clone(), "A".into(), "first".into(), vec![])
            .await?;
        let operation_id = "cancelled-B".to_owned();
        let handle = runtime.acp().prepare_composer(target.clone(), operation_id.clone())?;
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1, 1).write_to(&mut png, image::ImageFormat::Png)?;
        let attachments = vec![ComposerAttachmentSource::Bytes {
            filename: "discarded.png".into(),
            bytes: png.into_inner().into(),
        }];
        let cancel = async {
            activity.wait_for(|activity| *activity == Some(PromptActivity::Cancelling)).await?;
            ensure!(handle.cancel(), "new prompt must not have been sent");
            Ok::<_, anyhow::Error>(())
        };
        let (result, cancelled) = timeout(DEADLINE, async {
            tokio::join!(
                handle.submit_with_expected_run("retryable".into(), attachments.clone(), Vec::new(), Some(first.run)),
                cancel
            )
        })
        .await?;
        cancelled?;
        assert_eq!(result.unwrap_err().kind, AcpBusinessFailureKind::Cancelled);
        assert!(runtime.store.list_thread_attachments(&target.thread_id).await?.is_empty());
        assert_eq!(runtime.acp().session_snapshot(target.clone()).await?.active_run, Some(first.run));
        tokio::fs::write(&release, b"").await?;
        let observation = open.observation.as_mut().context("original observation")?;
        timeout(DEADLINE, async {
            loop {
                match observation.recv().await.context("observation closed")? {
                    AcpSessionEvent::Completed { completed } if completed.run == first.run => {
                        return Ok::<_, anyhow::Error>(());
                    }
                    AcpSessionEvent::EntryPage { changes } => ensure!(
                        !changes.iter().any(|change| matches!(change,
                            AcpEntryChange::Message { operation_id: Some(id), .. } if id == &operation_id
                        )),
                        "unadmitted replacement must not publish a user entry"
                    ),
                    _ => {}
                }
            }
        })
        .await??;
        let receipt = runtime
            .acp().submit_composer_request(AcpSubmitComposerRequest {
                target,
                operation_id,
                text: "retryable".into(),
                attachments,
                session_references: Vec::new(),
            expected_active_run: Some(first.run),
            })
            .await?;
        assert_eq!(receipt.run.sequence, first.run.sequence + 1);
        assert!(receipt.submitted_presentation[0].preview_attachment_id.is_some());
        Ok::<_, anyhow::Error>(())
    }
    .await;
    tokio::fs::write(&release, b"").await?;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}

fn composer_resources(
    runtime: &crate::StudioRuntime,
    target: &crate::AcpSessionTarget,
) -> Result<std::sync::Arc<super::AcpResources>> {
    runtime
        .session_commands
        .domain
        .table()
        .get(&crate::SessionId::new(target.session_id.clone())?)
        .context("ACP session owner")?
        .resident_acp(&target.thread_id)?
        .context("ACP composer resources")
}

#[tokio::test]
async fn acp_composer_handle_cancellation_releases_capacity_without_admitting_late_submission()
-> Result<()> {
    let fixture = Fixture::new("composer-submit").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let prepare = |id: &str| {
            runtime
                .acp()
                .prepare_composer(open.target.clone(), id.into())
        };
        assert!(!runtime.cancel_composer_operation("not-registered"));
        let cancelled = prepare("cancelled")?;
        let unused = prepare("unused")?;
        let _remaining = (2..64)
            .map(|index| prepare(&format!("reserved-{index}")))
            .collect::<Result<Vec<_>, _>>()?;
        assert!(!runtime.cancel_composer_operation("overflow"));
        let rejected = prepare("overflow");
        assert!(rejected.is_err());
        assert!(runtime.cancel_composer_operation("cancelled"));
        assert!(!runtime.cancel_composer_operation("cancelled"));
        let replacement = prepare("cancelled")?;
        assert_eq!(
            cancelled
                .submit("late".into(), vec![])
                .await
                .unwrap_err()
                .kind,
            AcpBusinessFailureKind::Cancelled
        );
        assert!(
            replacement.cancel(),
            "the old handle cannot release the replacement lease"
        );
        assert_eq!(
            replacement
                .submit("late after handle cancellation".into(), vec![])
                .await
                .unwrap_err()
                .kind,
            AcpBusinessFailureKind::Cancelled
        );
        drop(unused);
        let _reused_after_drop = prepare("unused")?;
        let _new = prepare("independent")?;
        let delayed = async { rejected?.submit("overflow".into(), vec![]).await };
        assert_eq!(
            delayed.await.unwrap_err().kind,
            AcpBusinessFailureKind::Preparation
        );
        assert!(!fixture.home.path().join("composer-prompts").try_exists()?);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn acp_composer_handle_preserves_an_accepted_run_after_the_receipt_waiter_drops() -> Result<()>
{
    let fixture = Fixture::new("composer-submit").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target.clone();
        let resources = composer_resources(runtime, &target)?;
        let title_gate = resources.title_update_admission().await.context("hold publication receipt")?;
        let handle = runtime.acp().prepare_composer(target.clone(), "accepted".into())?;
        let mut sending = Box::pin(handle.submit("original".into(), vec![]));
        let observer = open.observation.as_mut().context("ACP entry observation")?;
        let run = tokio::select! {
            receipt = &mut sending => anyhow::bail!("receipt passed the held title gate: {receipt:?}"),
            completed = timeout(DEADLINE, async {
                loop {
                    if let AcpSessionEvent::Completed { completed } =
                        observer.recv().await.context("ACP observation ended")?
                    {
                        ensure!(completed.result.is_ok());
                        return Ok::<_, anyhow::Error>(completed.run);
                    }
                }
            }) => completed??,
        };
        assert!(!handle.cancel());
        assert!(!runtime.cancel_composer_operation("accepted"));
        drop(sending);
        drop(title_gate);
        timeout(DEADLINE, async {
            loop {
                if resources.composer_receipts.lock().unwrap().iter()
                    .any(|(_, receipt)| receipt.operation_id == "accepted") {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }).await?;
        assert!(!runtime.cancel_composer_operation("accepted"));
        let replay = runtime.acp().prepare_composer(target, "accepted".into())?;
        assert!(!replay.cancel());
        let receipt = replay.submit("original".into(), vec![]).await?;
        assert_eq!(receipt.run, run);
        let sent = tokio::fs::read_to_string(fixture.home.path().join("composer-prompts"))
            .await
            .context("peer prompt log after the accepted run completed")?;
        assert_eq!(sent.lines().count(), 1, "{sent}");
        assert!(sent.contains("original"), "{sent}");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn acp_composer_can_cancel_before_fingerprinting() -> Result<()> {
    let fixture = Fixture::new("composer-submit").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target;
        let resources = composer_resources(runtime, &target)?;
        let (entered, release) = resources.composer_prepare_pause.arm(&target.thread_id);
        let cancel = async {
            timeout(DEADLINE, entered).await??;
            ensure!(runtime.cancel_composer_operation("cancel-before-fingerprint"));
            drop(release);
            Ok::<_, anyhow::Error>(())
        };
        let (result, cancel) = tokio::join!(
            runtime.acp().submit_composer(
                target.clone(),
                "cancel-before-fingerprint".into(),
                "Discarded text".into(),
                vec![],
            ),
            cancel
        );
        cancel?;
        assert_eq!(result.unwrap_err().kind, AcpBusinessFailureKind::Cancelled);
        assert!(!fixture.home.path().join("composer-prompts").try_exists()?);
        let (directory, _) = runtime
            .workspaces
            .directory_state
            .directory_facts(&target.thread_id)
            .context("ACP directory")?;
        assert!(matches!(
            directory.acp_title.context("ACP title")?.label,
            crate::studio::records::AcpTitleLabel::AwaitingInput
        ));
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn acp_composer_rolls_back_only_its_records_and_reports_failed_restoration() -> Result<()> {
    use crate::{ComposerAttachmentSource, studio::store::attachment::AttachmentWriteFault};

    const CLIP: &[u8] = b"\x00\x00\x00\x20ftypmp42";
    let fixture = Fixture::new("composer-submit").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target;
        let resources = composer_resources(runtime, &target)?;
        let mut completion = resources.session()?.completion_changes();
        let attachment = ComposerAttachmentSource::Bytes {
            filename: "accepted.mp4".into(),
            bytes: CLIP.into(),
        };
        let submit = |id: &str, attachment| {
            runtime
                .acp()
                .submit_composer(target.clone(), id.into(), id.into(), vec![attachment])
        };
        let receipt = submit("accepted", attachment.clone()).await?;
        assert_eq!(submit("accepted", attachment).await?, receipt);
        timeout(DEADLINE, async {
            while *completion.borrow_and_update() == 0 {
                completion.changed().await?;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let catalog = runtime
            .store
            .product()
            .registered_session_paths(&target.thread_id)?
            .attachments_catalog();
        let prior_catalog = tokio::fs::read(&catalog).await?;
        let backup = catalog.with_extension("fixture-backup");

        for (id, expected) in [
            ("rollback-ok", AcpBusinessFailureKind::Cancelled),
            ("catalog-error", AcpBusinessFailureKind::Preparation),
            ("rollback-error", AcpBusinessFailureKind::Publication),
        ] {
            let (entered, release) = if expected == AcpBusinessFailureKind::Preparation {
                runtime.store.pause_attachment_write(&target.thread_id)
            } else {
                resources.composer_submit_pause.arm(&target.thread_id)
            };
            let block_catalog = expected == AcpBusinessFailureKind::Publication;
            let cancel = async {
                timeout(DEADLINE, entered).await??;
                if block_catalog {
                    tokio::fs::rename(&catalog, &backup).await?;
                    tokio::fs::create_dir(&catalog).await?;
                } else if expected == AcpBusinessFailureKind::Preparation {
                    runtime.store.fail_attachment_write(
                        &target.thread_id,
                        AttachmentWriteFault::BeforeReplace,
                    );
                }
                ensure!(runtime.cancel_composer_operation(id));
                release.send(()).expect("ACP submission remains paused");
                Ok::<_, anyhow::Error>(())
            };
            let (result, cancel) = tokio::join!(
                submit(
                    id,
                    ComposerAttachmentSource::Bytes {
                        filename: format!("{id}.mp4"),
                        bytes: CLIP.into(),
                    }
                ),
                cancel,
            );
            cancel?;
            let failure = result.expect_err("ACP prompt must not be admitted");
            if block_catalog {
                tokio::fs::remove_dir(&catalog).await?;
                tokio::fs::rename(&backup, &catalog).await?;
                assert!(
                    failure.message.contains("Is a directory"),
                    "{}",
                    failure.message
                );
            }
            assert_eq!(failure.kind, expected, "{}", failure.message);
            if expected == AcpBusinessFailureKind::Preparation {
                assert!(
                    failure.message.contains("failure before replace"),
                    "{}",
                    failure.message
                );
            }
            if expected == AcpBusinessFailureKind::Publication {
                assert!(
                    failure.message.contains("ACP Cancelled"),
                    "{}",
                    failure.message
                );
                assert!(
                    failure
                        .message
                        .contains("Attachment catalog rollback failed"),
                    "{}",
                    failure.message
                );
                let records = runtime
                    .store
                    .list_thread_attachments(&target.thread_id)
                    .await?;
                assert_eq!(records.len(), 2);
                for record in records {
                    let location = runtime
                        .store
                        .thread_attachment_location(&target.thread_id, &record.id)
                        .await?
                        .context("retained location authority")?;
                    assert_eq!(
                        tokio::fs::read(location.local_path.context("retained file")?).await?,
                        CLIP
                    );
                }
            } else {
                assert_eq!(tokio::fs::read(&catalog).await?, prior_catalog);
            }
        }
        let sent = tokio::fs::read_to_string(fixture.home.path().join("composer-prompts")).await?;
        assert_eq!(sent.lines().count(), 1, "{sent}");
        assert_eq!(*completion.borrow(), 1);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn acp_composer_settles_a_catalog_failure_after_replace_before_releasing_files() -> Result<()>
{
    use crate::{ComposerAttachmentSource, studio::store::attachment::AttachmentWriteFault};

    const CLIP: &[u8] = b"\x00\x00\x00\x20ftypmp42";
    let fixture = Fixture::new("composer-submit").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target;
        let resources = composer_resources(runtime, &target)?;
        let mut completion = resources.session()?.completion_changes();
        let submit = |id: &str| {
            runtime.acp().submit_composer(
                target.clone(),
                id.into(),
                id.into(),
                vec![ComposerAttachmentSource::Bytes {
                    filename: format!("{id}.mp4"),
                    bytes: CLIP.into(),
                }],
            )
        };
        submit("original").await?;
        timeout(DEADLINE, async {
            while *completion.borrow_and_update() == 0 {
                completion.changed().await?;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let path = runtime
            .store
            .product()
            .registered_session_paths(&target.thread_id)?
            .attachments_catalog();
        let previous = tokio::fs::read(&path).await?;
        runtime.store.fail_attachment_write(
            &target.thread_id,
            AttachmentWriteFault::AfterReplace {
                fail_restore: false,
            },
        );
        let failure = submit("restored").await.unwrap_err();
        assert_eq!(failure.kind, AcpBusinessFailureKind::Preparation);
        assert!(failure.message.contains("directory sync failure"));
        assert_eq!(tokio::fs::read(&path).await?, previous);
        let mut uploads = tokio::fs::read_dir(
            runtime
                .store
                .session_attachment_uploads_dir(&target.thread_id)?,
        )
        .await?;
        assert!(uploads.next_entry().await?.is_some());
        assert!(
            uploads.next_entry().await?.is_none(),
            "restored publication leaked an upload"
        );

        runtime.store.fail_attachment_write(
            &target.thread_id,
            AttachmentWriteFault::AfterReplace { fail_restore: true },
        );
        let failure = submit("needs-repair").await.unwrap_err();
        assert_eq!(failure.kind, AcpBusinessFailureKind::Publication);
        assert_eq!(
            failure.message,
            "attachment catalog write failed and restoration could not be confirmed"
        );
        let records = runtime
            .store
            .list_thread_attachments(&target.thread_id)
            .await?;
        assert_eq!(
            records
                .iter()
                .filter_map(|record| record.filename.as_deref())
                .collect::<Vec<_>>(),
            ["original.mp4", "needs-repair.mp4"]
        );
        for record in records {
            let location = runtime
                .store
                .thread_attachment_location(&target.thread_id, &record.id)
                .await?
                .context("retained location authority")?;
            assert_eq!(
                tokio::fs::read(location.local_path.context("retained file")?).await?,
                CLIP
            );
        }
        let sent = tokio::fs::read_to_string(fixture.home.path().join("composer-prompts")).await?;
        assert_eq!(sent.lines().count(), 1, "{sent}");
        assert!(sent.contains("original"), "{sent}");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}

async fn peer_turn(
    fixture: &Fixture,
    open: &mut AcpSessionOpen,
    prompt: &str,
    updates: Value,
) -> Result<()> {
    tokio::fs::write(
        fixture.home.path().join("title-updates.json"),
        serde_json::to_vec(&updates)?,
    )
    .await?;
    let run = fixture
        .runtime
        .acp()
        .prompt_session(open.target.clone(), vec![text(prompt)])
        .await?;
    let observer = open.observation.as_mut().context("original ACP observer")?;
    timeout(DEADLINE, async {
        loop {
            if let AcpSessionEvent::Completed { completed } = observer
                .recv()
                .await
                .context("ACP closed before completion")?
            {
                ensure!(completed.run == run && completed.result.is_ok());
                return Ok(());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn composer_archives_image_previews_independently_of_acp_delivery() -> Result<()> {
    use crate::{
        AcpAttachmentDelivery as Delivery, AcpAttachmentFallbackReason as Fallback,
        AttachmentStorage, ComposerAttachmentSource,
    };
    use base64::{Engine, engine::general_purpose::STANDARD};
    use image::{DynamicImage, ImageFormat, RgbImage};

    fn textured_png(width: u32, height: u32) -> Result<Vec<u8>> {
        let mut state = 123_456_u32;
        let bytes = (0..width * height * 3)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        let pixels = RgbImage::from_raw(width, height, bytes).context("fixture dimensions")?;
        let mut encoded = std::io::Cursor::new(Vec::new());
        DynamicImage::from(pixels).write_to(&mut encoded, ImageFormat::Png)?;
        Ok(encoded.into_inner())
    }

    let direct_png = textured_png(512, 512)?;
    assert!(direct_png.len() > 512 * 1024 && direct_png.len() < 2 * 1024 * 1024);
    let oversized_png = textured_png(1000, 800)?;
    assert!(oversized_png.len() > 2 * 1024 * 1024);
    let mut bmp = std::io::Cursor::new(Vec::new());
    DynamicImage::new_rgb8(20, 10).write_to(&mut bmp, ImageFormat::Bmp)?;
    let bmp = bmp.into_inner();

    for (mode, expected) in [
        (
            "composer-submit",
            vec![
                (Delivery::Direct, None, "image"),
                (Delivery::Direct, None, "image"),
                (
                    Delivery::LocationLink,
                    Some(Fallback::Budget),
                    "resource_link",
                ),
            ],
        ),
        (
            "normal",
            vec![
                (
                    Delivery::LocationLink,
                    Some(Fallback::Unsupported),
                    "resource_link",
                ),
                (
                    Delivery::LocationLink,
                    Some(Fallback::Unsupported),
                    "resource_link",
                ),
            ],
        ),
    ] {
        let fixture = Fixture::new(mode).await?;
        let runtime = &fixture.runtime;
        let outcome = async {
            let mut open = fixture.open().await?;
            Fixture::ready(&mut open).await?;
            open.completion.wait().await?;
            let target = open.target.clone();
            let attachments = if mode == "composer-submit" {
                let outside = fixture.home.path().join("oversized.png");
                tokio::fs::write(&outside, &oversized_png).await?;
                vec![
                    ComposerAttachmentSource::Bytes {
                        filename: "photo.png".into(),
                        bytes: direct_png.clone().into(),
                    },
                    ComposerAttachmentSource::Bytes {
                        filename: "icon.bmp".into(),
                        bytes: bmp.clone().into(),
                    },
                    ComposerAttachmentSource::LocalFile {
                        path: outside,
                        security_bookmark: None,
                    },
                ]
            } else {
                let inside = std::path::Path::new(&fixture.workspace.path).join("image.bmp");
                let outside = fixture.home.path().join("outside.bmp");
                DynamicImage::new_rgb8(3000, 2400).save(&inside)?;
                assert!(tokio::fs::metadata(&inside).await?.len() > 20 * 1024 * 1024);
                tokio::fs::copy(&inside, &outside).await?;
                [inside, outside]
                    .into_iter()
                    .map(|path| ComposerAttachmentSource::LocalFile {
                        path,
                        security_bookmark: None,
                    })
                    .collect()
            };
            let receipt = runtime
                .acp()
                .submit_composer(
                    target.clone(),
                    "image-previews".into(),
                    "look".into(),
                    attachments,
                )
                .await?;
            let observer = open.observation.as_mut().context("ACP observation")?;
            timeout(DEADLINE, async {
                loop {
                    if let AcpSessionEvent::Completed { completed } =
                        observer.recv().await.context("ACP observation closed")?
                    {
                        ensure!(completed.run == receipt.run && completed.result.is_ok());
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            })
            .await??;
            let logged =
                tokio::fs::read_to_string(fixture.home.path().join("business-prompts.jsonl"))
                    .await?;
            let blocks: Vec<Value> = serde_json::from_str(logged.trim())?;
            let blocks = &blocks[blocks.len() - expected.len()..];
            assert_eq!(receipt.submitted_presentation.len(), expected.len());
            let records = runtime
                .list_thread_attachment_records(target.thread_id.clone())
                .await?;
            for ((part, block), (delivery, reason, kind)) in receipt
                .submitted_presentation
                .iter()
                .zip(blocks)
                .zip(expected)
            {
                assert_eq!(part.delivery, delivery);
                assert_eq!(part.fallback_reason, reason);
                assert_eq!(block["type"], kind);
                let id = part
                    .preview_attachment_id
                    .as_ref()
                    .context("missing image preview ID")?;
                let record = records
                    .iter()
                    .find(|record| &record.id == id)
                    .context("preview ID belongs to thread")?;
                let bytes = runtime
                    .read_thread_attachment(target.thread_id.clone(), id.clone())
                    .await?;
                let preview = image::load_from_memory(&bytes)?;
                assert!(preview.width().max(preview.height()) <= 1280 && bytes.len() <= 512 * 1024);
                if delivery == Delivery::Direct {
                    let AttachmentStorage::Retained {
                        preview:
                            Some(crate::LocationPreviewSnapshot {
                                resource_id,
                                byte_size,
                                ..
                            }),
                        ..
                    } = &record.storage
                    else {
                        anyhow::bail!("direct image must carry the preview snapshot");
                    };
                    assert_eq!(block["mimeType"], "image/png");
                    let sent =
                        STANDARD.decode(block["data"].as_str().context("inline image data")?)?;
                    if part.slot == 0 {
                        assert_eq!(sent, direct_png);
                        assert_ne!(sent, bytes);
                        let path = runtime
                            .store
                            .product()
                            .session_resources_dir(&target.thread_id)?
                            .join(pl_studio_storage::resource_store::resource_key(
                                resource_id,
                            )?);
                        tokio::fs::OpenOptions::new()
                            .write(true)
                            .open(path)
                            .await?
                            .set_len(byte_size + 1)
                            .await?;
                        let error = runtime
                            .read_thread_attachment(target.thread_id.clone(), id.clone())
                            .await
                            .expect_err("snapshot must reject a different on-disk length");
                        assert!(matches!(
                            error.downcast_ref::<any_agent::context::ResourceReadError>(),
                            Some(any_agent::context::ResourceReadError::Integrity(_))
                        ));
                    } else {
                        assert_eq!(image::guess_format(&sent)?, ImageFormat::Png);
                        assert_eq!(sent, bytes);
                    }
                } else {
                    let AttachmentStorage::Retained {
                        preview: Some(snapshot),
                        ..
                    } = &record.storage
                    else {
                        anyhow::bail!("location must carry the preview snapshot");
                    };
                    assert_eq!(snapshot.byte_size, bytes.len() as u64);
                    assert!(block.get("data").is_none());
                }
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let shutdown = runtime.shutdown_runtime().await;
        outcome?;
        shutdown?;
    }
    Ok(())
}

#[tokio::test]
async fn composer_uses_one_position_block_and_preserves_the_user_title() -> Result<()> {
    use crate::{AcpAttachmentDelivery, AcpAttachmentFallbackReason, ComposerAttachmentSource};

    let fixture = Fixture::new("composer-submit").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let peer_echo = json!({
            "content": {"type":"text","text":"peer-formatted continuation"},
            "_meta": {"operationId":"peer-claim"}
        });
        tokio::fs::write(
            fixture.home.path().join("composer-entry-echo.json"),
            serde_json::to_vec(&peer_echo)?,
        )
        .await?;
        let mut open = fixture.open().await?;
        Fixture::ready(&mut open).await?;
        open.completion.wait().await?;
        let target = open.target.clone();
        let outside = fixture.home.path().join("original.mp4");
        let inside = std::path::Path::new(&fixture.workspace.path).join("linked.mp4");
        tokio::fs::write(&outside, b"\x00\x00\x00\x20ftypmp42").await?;
        tokio::fs::write(&inside, b"\x00\x00\x00\x20ftypmp42").await?;
        let mut preview = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1, 1).write_to(&mut preview, image::ImageFormat::Png)?;
        let preview = preview.into_inner();
        let attachments = vec![
            ComposerAttachmentSource::Bytes {
                filename: "notes.txt".into(),
                bytes: b"embedded text".as_slice().into(),
            },
            ComposerAttachmentSource::LocalFile {
                path: outside.clone(),
                security_bookmark: None,
            },
            ComposerAttachmentSource::Bytes {
                filename: "image.png".into(),
                bytes: preview.clone().into(),
            },
            ComposerAttachmentSource::LocalFile {
                path: inside.clone(),
                security_bookmark: None,
            },
        ];
        let expected_user_blocks = attachments.len() + 1;
        let receipt = runtime
            .acp()
            .submit_composer(
                target.clone(),
                "composer-one".into(),
                "User title".into(),
                attachments.clone(),
            )
            .await?;
        let observer = open.observation.as_mut().context("original observation")?;
        let user_chunks = timeout(DEADLINE, async {
            let mut user_chunks = Vec::new();
            loop {
                match observer.recv().await.context("observation ended")? {
                    AcpSessionEvent::EntryPage { changes } => {
                        for change in changes {
                            if let AcpEntryChange::Message {
                                index,
                                part,
                                kind: AcpEntryKind::User,
                                operation_id,
                                chunks,
                            } = change
                            {
                                assert_eq!((index, part), (0, 0));
                                assert_eq!(
                                    operation_id.as_deref(),
                                    Some(receipt.operation_id.as_str())
                                );
                                user_chunks.extend(chunks);
                            }
                        }
                    }
                    AcpSessionEvent::Completed { completed } => {
                        ensure!(completed.run == receipt.run && completed.result.is_ok());
                        return Ok::<_, anyhow::Error>(user_chunks);
                    }
                    _ => {}
                }
            }
        })
        .await??;
        assert_eq!(receipt.target_instance, target.instance);
        assert_eq!(receipt.operation_id, "composer-one");
        assert_eq!(
            receipt.submitted_presentation[0].delivery,
            AcpAttachmentDelivery::Direct
        );
        assert_eq!(receipt.submitted_presentation[0].location, None);
        for (slot, original) in [(1, &outside), (3, &inside)] {
            let attachment = &receipt.submitted_presentation[slot];
            assert_eq!(attachment.delivery, AcpAttachmentDelivery::LocationLink);
            assert_eq!(attachment.domain, Some(crate::AttachmentDomain::Workspace));
            let copy = attachment
                .location
                .as_deref()
                .context("working copy path")?;
            assert_ne!(std::path::Path::new(copy), original);
            assert_eq!(
                tokio::fs::read(copy).await?,
                tokio::fs::read(original).await?
            );
        }
        assert_eq!(
            receipt.submitted_presentation[1].fallback_reason,
            Some(AcpAttachmentFallbackReason::Unsupported)
        );
        assert_eq!(
            runtime
                .acp()
                .submit_composer(
                    target.clone(),
                    "composer-one".into(),
                    "User title".into(),
                    attachments
                )
                .await?,
            receipt
        );
        let saved = tokio::fs::read_to_string(fixture.home.path().join("composer-prompts")).await?;
        assert_eq!(saved.lines().count(), 1);
        let blocks: Vec<Value> = serde_json::from_str(saved.trim())?;
        assert_eq!(user_chunks.len(), expected_user_blocks + 1);
        let (appended, submitted) = user_chunks
            .split_last()
            .context("peer continuation missing")?;
        let appended = serde_json::to_value(appended)?;
        assert_eq!(appended["messageId"], "composer-entry");
        assert_eq!(appended["content"], peer_echo["content"]);
        assert_eq!(appended["_meta"], peer_echo["_meta"]);
        let host_blocks = blocks
            .len()
            .checked_sub(expected_user_blocks)
            .context("outbound prompt lost user blocks")?;
        assert_eq!(
            serde_json::to_value(
                submitted
                    .iter()
                    .map(|chunk| &chunk.content)
                    .collect::<Vec<_>>()
            )?,
            Value::Array(blocks[host_blocks..].to_vec())
        );
        assert!(!saved.contains(&receipt.operation_id));
        let host_states: Vec<_> = blocks[..host_blocks]
            .iter()
            .filter_map(|block| block["text"].as_str())
            .filter(|text| text.starts_with("[Studio Host State]"))
            .collect();
        let [sent_host_state] = host_states.as_slice() else {
            anyhow::bail!("expected exactly one workflow context block, got {host_states:?}");
        };
        let retained_host_state = runtime
            .acp()
            .read_agent_info(target.clone())
            .await?
            .latest_turn_host_state
            .context("Composer admission did not retain its host state")?;
        assert_eq!(retained_host_state.content, *sent_host_state);
        assert_eq!(retained_host_state.run_sequence, Some(receipt.run.sequence));
        assert!(
            blocks[..host_blocks]
                .iter()
                .all(|block| block["annotations"]["audience"] == json!(["assistant"]))
        );
        assert!(blocks.iter().any(
            |block| block["type"] == "resource" && block["resource"]["text"] == "embedded text"
        ));
        assert_eq!(
            blocks
                .iter()
                .filter(|block| block["uri"]
                    .as_str()
                    .is_some_and(|text| text.ends_with("original.mp4")))
                .count(),
            1
        );
        assert_eq!(
            blocks
                .iter()
                .filter(|block| block["type"] == "resource_link")
                .count(),
            2
        );
        let (directory, _) = runtime
            .workspaces
            .directory_state
            .directory_facts(&target.thread_id)
            .context("published ACP directory")?;
        assert_eq!(directory.display_title(), "User title");
        let preview_id = receipt.submitted_presentation[2]
            .preview_attachment_id
            .clone()
            .context("bounded ACP image preview")?;
        assert_eq!(
            runtime
                .read_thread_attachment(target.thread_id.clone(), preview_id)
                .await?,
            preview
        );
        let records = runtime
            .list_thread_attachment_records(target.thread_id.clone())
            .await?;
        assert_eq!(records.len(), 4);
        let authorities = runtime
            .store
            .attachment_authorizations(&target.thread_id)
            .await?;
        let locator_id = &authorities
            .iter()
            .find(|authority| authority.attachment_id == records[1].id)
            .context("working copy authorization")?
            .authorization_id;
        let authority = runtime
            .store
            .validate_host_attachment_authorization(
                &target.session_id,
                &target.thread_id,
                locator_id,
            )
            .await?;
        assert_eq!(
            authority.path.to_str(),
            receipt.submitted_presentation[1].location.as_deref()
        );
        assert!(
            runtime
                .store
                .validate_host_attachment_authorization(
                    "other-session",
                    &target.thread_id,
                    locator_id
                )
                .await
                .is_err()
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn acp_catalog_write_allows_another_session_and_cancelled_input_never_reaches_the_peer()
-> Result<()> {
    use crate::ComposerAttachmentSource;

    let fixture = Fixture::new("composer-submit").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let mut a = fixture.open().await?;
        let mut b = fixture.open().await?;
        Fixture::ready(&mut a).await?;
        Fixture::ready(&mut b).await?;
        a.completion.wait().await?;
        b.completion.wait().await?;
        let (reached, release) = runtime.store.pause_attachment_write(&a.target.thread_id);
        let request = |target, id: &str| {
            runtime.acp().submit_composer(
                target,
                id.into(),
                id.into(),
                vec![ComposerAttachmentSource::Bytes {
                    filename: "clip.mp4".into(),
                    bytes: b"\x00\x00\x00\x20ftypmp42".as_slice().into(),
                }],
            )
        };
        let prompt = request(a.target.clone(), "cancelled-composer");
        let overlap = async {
            timeout(DEADLINE, reached).await??;
            let receipt =
                timeout(DEADLINE, request(b.target.clone(), "independent-composer")).await??;
            assert_eq!(receipt.target_instance, b.target.instance);
            let observer = b.observation.as_mut().context("B observation")?;
            timeout(DEADLINE, async {
                loop {
                    if let AcpSessionEvent::Completed { completed } =
                        observer.recv().await.context("B ACP observation ended")?
                    {
                        ensure!(completed.run == receipt.run && completed.result.is_ok());
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            })
            .await??;
            assert!(runtime.cancel_composer_operation("cancelled-composer"));
            release.send(()).expect("ACP write still paused");
            Ok::<_, anyhow::Error>(())
        };
        let (prompt, overlap) = tokio::join!(prompt, overlap);
        overlap?;
        assert!(prompt.is_err(), "cancelled ACP input was accepted");
        assert!(
            runtime
                .store
                .list_thread_attachments(&a.target.thread_id)
                .await?
                .is_empty()
        );
        let uploads = runtime
            .store
            .session_attachment_uploads_dir(&a.target.thread_id)?;
        assert!(
            tokio::fs::read_dir(uploads)
                .await?
                .next_entry()
                .await?
                .is_none()
        );
        let sent = tokio::fs::read_to_string(fixture.home.path().join("composer-prompts")).await?;
        assert_eq!(sent.lines().count(), 1, "{sent}");
        assert!(sent.contains("independent-composer"), "{sent}");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn acp_peer_titles_outrank_lists_and_survive_reopen_without_overriding_alias() -> Result<()> {
    let fixture = Fixture::new("session-titles").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let mut open = open_root(&fixture).await?;
        let target = open.target.clone();
        let thread = &target.thread_id;
        let directory = runtime.observe_thread(thread.clone())?;
        let current = || {
            runtime
                .workspaces
                .directory_state
                .directory_facts(thread)
                .context("published root")
                .map(|(session, _)| session)
        };
        ensure!(next_title(&directory).await? == "New Session");
        peer_turn(
            &fixture,
            &mut open,
            "  Fix\n the documentation  ",
            json!([]),
        )
        .await?;
        ensure!(next_title(&directory).await? == "Fix the documentation");
        let snapshot = runtime.acp().session_snapshot(target.clone()).await?;
        let remote_id = snapshot.acp_session_id.context("peer session ID")?;
        let cwd = &fixture.workspace.path;
        let listing = fixture.home.path().join("listed.json");
        tokio::fs::write(
            &listing,
            serde_json::to_vec(&json!([
                {"sessionId":remote_id,"cwd":"/wrong-workspace","title":"Wrong directory"},
                {"sessionId":"unassociated","cwd":cwd,"title":"Wrong session"}
            ]))?,
        )
        .await?;
        runtime
            .acp()
            .list_sessions(target.clone(), ListSessionsRequest::new())
            .await?;
        ensure!(current()?.display_title() == "Fix the documentation");
        ensure!(
            pl_studio_session::session_reads::read_catalog_members_for_project(
                runtime.store.product(),
                &fixture.workspace.id
            )?
            .len()
                == 1
        );
        tokio::fs::write(
            &listing,
            serde_json::to_vec(&json!([
                {"sessionId":remote_id,"cwd":cwd,"title":"Listed document title"}
            ]))?,
        )
        .await?;
        // Already-bound remote sessions are filtered from the external adoption list
        // while their listed titles still synchronize into the local directory.
        ensure!(
            runtime
                .acp()
                .list_sessions(target.clone(), ListSessionsRequest::new())
                .await?
                .sessions
                .is_empty()
        );
        ensure!(next_title(&directory).await? == "Listed document title");

        peer_turn(
            &fixture,
            &mut open,
            "Fix the documentation",
            json!([
                {"sessionId":"wrong-session","fields":{"title":"Wrong push"}},
                {"fields":{"title":"Server document title"}},
                {"fields":{"updatedAt":"2026-01-01T00:00:00Z"}}
            ]),
        )
        .await?;
        ensure!(next_title(&directory).await? == "Server document title");
        runtime
            .acp()
            .list_sessions(target.clone(), ListSessionsRequest::new())
            .await?;
        ensure!(current()?.display_title() == "Server document title");

        peer_turn(
            &fixture,
            &mut open,
            "Follow up",
            json!([{"fields":{"title":null}}]),
        )
        .await?;
        ensure!(next_title(&directory).await? == "Fix the documentation");
        runtime
            .acp()
            .list_sessions(target.clone(), ListSessionsRequest::new())
            .await?;
        ensure!(current()?.display_title() == "Fix the documentation");

        // An alias to the same visible value is still an explicit user choice.
        runtime
            .rename_thread(
                "user-alias".into(),
                thread.clone(),
                "Fix the documentation".into(),
            )
            .await?;
        peer_turn(
            &fixture,
            &mut open,
            "Another follow-up",
            json!([{"fields":{"title":"Alias-hidden peer title"}}]),
        )
        .await?;
        timeout(DEADLINE, async {
            loop {
                let session = current()?;
                if session.acp_title.and_then(|state| state.peer)
                    == Some(AcpPeerTitle::Pushed {
                        title: Some("Alias-hidden peer title".into()),
                    })
                {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await??;
        ensure!(current()?.display_title() == "Fix the documentation");
        ensure!(
            runtime
                .acp()
                .close_session(target.clone())
                .await?
                .local_complete
        );
        ensure!(
            current()?.acp_title.context("ACP metadata")?.peer
                == Some(AcpPeerTitle::Pushed {
                    title: Some("Alias-hidden peer title".into())
                })
        );

        tokio::fs::write(
            fixture.home.path().join("load-title"),
            "Reopened peer title",
        )
        .await?;
        let mut reopened = runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "business-peer".into(),
                expected_connection_revision: fixture.revision,
                workspace_id: fixture.workspace.id.clone(),
                thread_id: Some(thread.clone()),
                intent: AcpOpenIntent::Load {
                    session_id: remote_id,
                },
            })
            .await?;
        Fixture::ready(&mut reopened).await?;
        ensure!(reopened.target.instance != target.instance);
        timeout(DEADLINE, async {
            loop {
                if current()?.acp_title.and_then(|state| state.peer)
                    == Some(AcpPeerTitle::Pushed {
                        title: Some("Reopened peer title".into()),
                    })
                {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await??;
        ensure!(current()?.display_title() == "Fix the documentation");
        ensure!(
            runtime
                .acp()
                .close_session(reopened.target)
                .await?
                .local_complete
        );
        directory.close().await?;
        ensure!(
            directory.next().await?.is_none(),
            "closed observation emitted a frame"
        );
        Ok::<_, anyhow::Error>(target.session_id)
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let session_id = outcome?;
    shutdown?;
    let catalog = CatalogStore::load(
        runtime.store.product().paths().catalog_file(),
        pl_studio_migration::catalog::schema::load_document,
    )
    .await?;
    let stored = catalog
        .get_session(&session_id)
        .context("persisted title")?;
    ensure!(stored.display_title() == "Fix the documentation");
    ensure!(
        stored.acp_title.context("persisted ACP metadata")?.peer
            == Some(AcpPeerTitle::Pushed {
                title: Some("Reopened peer title".into())
            })
    );
    Ok(())
}

#[tokio::test]
async fn first_accepted_acp_input_sets_the_fallback_after_a_rejected_prompt() -> Result<()> {
    let fixture = Fixture::new("session-titles").await?;
    let runtime = &fixture.runtime;
    let outcome = async {
        let mut open = open_root(&fixture).await?;
        let target = open.target.clone();
        let thread = &target.thread_id;
        let directory = runtime.observe_thread(thread.clone())?;
        ensure!(next_title(&directory).await? == "New Session");
        ensure!(
            runtime
                .acp()
                .prompt_session(
                    target.clone(),
                    vec![
                        text("not accepted"),
                        ContentBlock::Image(ImageContent::new("AA==", "image/png"))
                    ]
                )
                .await
                .unwrap_err()
                .kind
                == AcpBusinessFailureKind::Unsupported
        );
        peer_turn(&fixture, &mut open, "  Actual\t first input  ", json!([])).await?;
        ensure!(next_title(&directory).await? == "Actual first input");
        peer_turn(
            &fixture,
            &mut open,
            "Must not rename the session",
            json!([]),
        )
        .await?;
        let (session, _) = runtime
            .workspaces
            .directory_state
            .directory_facts(thread)
            .context("published root")?;
        ensure!(session.display_title() == "Actual first input");
        ensure!(runtime.acp().close_session(target).await?.local_complete);
        directory.close().await?;
        ensure!(
            directory.next().await?.is_none(),
            "closed observation emitted a frame"
        );

        let attachments = open_root(&fixture).await?;
        let target = attachments.target;
        let attachment_directory = runtime.observe_thread(target.thread_id.clone())?;
        ensure!(next_title(&attachment_directory).await? == "New Session");
        runtime
            .acp()
            .prompt_session(
                target.clone(),
                vec![ContentBlock::ResourceLink(ResourceLink::new(
                    "fixture",
                    "file:///fixture",
                ))],
            )
            .await?;
        let (session, _) = runtime
            .workspaces
            .directory_state
            .directory_facts(&target.thread_id)
            .context("attachment-only root")?;
        ensure!(session.display_title() == "New Session");
        ensure!(runtime.acp().close_session(target).await?.local_complete);
        attachment_directory.close().await?;
        ensure!(attachment_directory.next().await?.is_none());
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    outcome?;
    shutdown?;
    Ok(())
}
