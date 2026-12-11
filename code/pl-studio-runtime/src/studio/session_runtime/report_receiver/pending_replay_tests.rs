use super::*;
use crate::studio::session_runtime::pending_delivery::{
    PENDING_NATIVE_DELIVERY_FORMAT, PENDING_NATIVE_DELIVERY_VERSION, PendingNativeDelivery,
};
use any_agent::thread::extensions::ExtensionMutation;

fn report(evidence: &str) -> Result<any_agent::thread::inbox::ThreadMessage> {
    let child = Fixture::protocol("child", Some("parent"));
    let body = frozen_report_body(&child, 1, evidence)?;
    Ok(any_agent::thread::inbox::ThreadMessage {
        kind: AgentMessageKind::Report,
        id: crate::studio::agent_close::legacy_terminal_report_id("child", 1.try_into()?),
        source_id: "studio.child:child".into(),
        payload: OpaquePayload::new("pl.studio.turn-report", 3, body.clone())?,
        context: vec![ContextContent::Text { text: body.into() }],
    })
}

fn review_exception(
    child: &crate::Thread,
    original_report_id: Option<&str>,
    version: u32,
) -> Result<any_agent::thread::inbox::ThreadMessage> {
    use crate::studio::session_runtime::review_delivery::{
        DeliveryExceptionOutcome, DeliveryExceptionReason, DeliveryObservation, MESSAGE_FORMAT,
        ReviewDeliveryException,
    };
    let exception = ReviewDeliveryException {
        reviewer_id: child.id.clone(),
        turn_id: "original-terminal-turn".into(),
        input_id: None,
        terminal_sequence: 1,
        target_agent_id: "parent".into(),
        feedback_message_id: crate::studio::session_runtime::agent_review::review_message_id(
            &child.id,
            "original-terminal-turn",
            1,
        ),
        original_report_id: original_report_id.map(str::to_owned),
        observation: DeliveryObservation::Reconciliation,
        outcome: DeliveryExceptionOutcome::Unconfirmed {
            reason: DeliveryExceptionReason::MissingFrozenBaseline,
        },
    };
    let content = serde_json::to_string(&exception)?;
    Ok(any_agent::thread::inbox::ThreadMessage {
        id: exception.message_id(),
        kind: AgentMessageKind::Report,
        source_id: format!("studio.review:{}", child.id),
        payload: OpaquePayload::new(MESSAGE_FORMAT, version, content.clone())?,
        context: vec![ContextContent::Text {
            text: content.into(),
        }],
    })
}

fn explicit_epoch_report(
    child: &crate::Thread,
    epoch: any_agent::thread::current::RuntimeEpoch,
) -> Result<any_agent::thread::inbox::ThreadMessage> {
    let mut report: serde_json::Value = serde_json::from_str(&frozen_report_body(
        child,
        1,
        "explicit epoch source report",
    )?)?;
    report["runtimeEpoch"] = epoch.to_string().into();
    let id = crate::studio::agent_close::terminal_report_id(
        &child.id,
        epoch,
        std::num::NonZeroU64::new(1).context("nonzero terminal sequence")?,
    );
    let body = serde_json::to_string(&report)?;
    Ok(any_agent::thread::inbox::ThreadMessage {
        kind: AgentMessageKind::Report,
        id,
        source_id: format!("studio.child:{}", child.id),
        payload: OpaquePayload::new("pl.studio.turn-report", 3, body.clone())?,
        context: vec![ContextContent::Text { text: body.into() }],
    })
}

#[tokio::test]
async fn review_exception_ack_settles_exact_source_before_marker_cleanup() -> Result<()> {
    for legacy in [false, true] {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let parent = Fixture::protocol("parent", None);
        let child = Fixture::protocol("child", Some("parent"));
        save_cold_thread(&store, &parent).await?;
        save_cold_thread(&store, &child).await?;
        let (original, exception) = if legacy {
            let original = report("legacy report source")?;
            let exception = review_exception(&child, None, 1)?;
            (original, exception)
        } else {
            let epoch = any_agent::thread::current::RuntimeEpoch::new();
            let original = explicit_epoch_report(&child, epoch)?;
            let exception = review_exception(&child, Some(&original.id), 2)?;
            (original, exception)
        };
        save_terminal_report_with_run_id(
            &store,
            &child,
            original.clone(),
            crate::studio::agent_close::terminal_report_run_id(&original)
                .and_then(|run_id| run_id.parse().ok())
                .unwrap_or_default(),
        )
        .await?;
        assert_eq!(
            crate::studio::session_runtime::native_terminal::saved_obligations(&store, &child)
                .await?
                .len(),
            1,
            "the source History obligation is present before exception acceptance"
        );

        let resources = close_factory(&store)?;
        let fixture = Fixture::new(store.clone())?;
        resources.install(&fixture.owner).await?;
        fixture
            .owner
            .acknowledge_review_exception(&parent.id, exception.clone(), false)
            .await?;

        let current = store
            .state_for(&parent.workspace_id, &parent.id)?
            .load_current()
            .await?
            .context("recipient Current after exception acceptance")?;
        assert!(current.state.inbox.iter().any(|record| {
            record.message.id == exception.id && record.message.digest() == exception.digest()
        }));
        assert!(
            !current.state.extensions.contains_key(
                &PendingNativeDelivery::from_terminal_message(exception.clone(), false)?
                    .extension_id()
            ),
            "accepted exception marker is removed only after source ACK"
        );
        if legacy {
            assert!(
                fixture
                    .owner
                    .native_terminal_is_settled(&child.id, &original)
                    .await?,
                "legacy exception settles the actual legacy terminal report"
            );
            assert_eq!(
                crate::studio::session_runtime::native_terminal::saved_obligations(&store, &child)
                    .await?
                    .len(),
                0
            );
        } else {
            assert!(
                fixture
                    .owner
                    .native_terminal_is_settled(&child.id, &original)
                    .await?
            );
            assert!(
                crate::studio::session_runtime::native_terminal::saved_obligations(&store, &child)
                    .await?
                    .is_empty(),
                "v2 exception settles its exact source obligation"
            );
        }
        assert!(fixture.owner.close_session().await.is_empty());
        fixture.stop_writers().await?;
        resources.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn legacy_review_delivery_recovery_reuses_saved_v1_fact_without_upgrade() -> Result<()> {
    use crate::studio::session_runtime::review_delivery::{
        DeliveryExceptionOutcome, DeliveryExceptionReason, DeliveryObservation,
        ReviewDeliveryException, ReviewDeliveryFact,
    };
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let parent = Fixture::protocol("parent", None);
    let child = Fixture::protocol("child", Some("parent"));
    save_cold_thread(&store, &parent).await?;
    let resources = close_factory(&store)?;
    let fixture = Fixture::new(store.clone())?;
    resources.install(&fixture.owner).await?;
    let services = fixture.owner.0.state().host.agent_services.clone().unwrap();
    let source_thread = fixture.add("child", Some("parent")).await?;
    source_thread
        .send_message(any_agent::thread::inbox::ThreadMessage {
            id: "advance-before-saved-review-fact".into(),
            kind: AgentMessageKind::Task,
            source_id: "test".into(),
            payload: OpaquePayload::new("pl.studio.test", 1, "{}")?,
            context: vec![ContextContent::Text {
                text: "advance source effect sequence".into(),
            }],
        })
        .await?;
    let saved_message = review_exception(&child, None, 1)?;
    let saved = services
        .persist_review_delivery(
            &fixture.owner,
            &child.id,
            ReviewDeliveryFact {
                terminal_sequence: 1,
                message: saved_message.clone(),
            },
        )
        .await?;
    let channel = store
        .product()
        .thread_persistence()
        .history_channel(&child.id);
    let through = channel.handoff_ticket();
    channel.await_handoff_durable(&child.id, through).await?;

    let mut changed: ReviewDeliveryException =
        serde_json::from_str(saved_message.payload.content())?;
    changed.observation = DeliveryObservation::LiveTerminal;
    changed.outcome = DeliveryExceptionOutcome::Rejected {
        reason: DeliveryExceptionReason::TargetUnavailable,
    };
    let changed_content = serde_json::to_string(&changed)?;
    let same_version_candidate = ReviewDeliveryFact {
        terminal_sequence: 1,
        message: any_agent::thread::inbox::ThreadMessage {
            payload: OpaquePayload::new(
                crate::studio::session_runtime::review_delivery::MESSAGE_FORMAT,
                crate::studio::session_runtime::review_delivery::LEGACY_MESSAGE_VERSION,
                changed_content.clone(),
            )?,
            context: vec![ContextContent::Text {
                text: changed_content.into(),
            }],
            ..saved_message.clone()
        },
    };
    let resumed =
        crate::studio::session_runtime::review_dispatch::persist_or_reuse_review_delivery(
            &fixture.owner,
            &services,
            &child,
            same_version_candidate,
        )
        .await?;
    assert_eq!(resumed.message, saved_message);
    assert_eq!(resumed.message.digest(), saved.message.digest());
    assert_eq!(resumed.message.payload.version(), 1);

    let legacy_source_id = crate::studio::agent_close::legacy_terminal_report_id(
        &child.id,
        std::num::NonZeroU64::new(1).context("nonzero terminal sequence")?,
    );
    let upgrade_candidate = review_exception(&child, Some(&legacy_source_id), 2)?;
    let rejected =
        crate::studio::session_runtime::review_dispatch::persist_or_reuse_review_delivery(
            &fixture.owner,
            &services,
            &child,
            ReviewDeliveryFact {
                terminal_sequence: 1,
                message: upgrade_candidate,
            },
        )
        .await;
    assert!(
        rejected.is_err(),
        "legacy fact must not be upgraded under its old ID"
    );
    let saved_after =
        crate::studio::session_runtime::review_dispatch::persist_or_reuse_review_delivery(
            &fixture.owner,
            &services,
            &child,
            ReviewDeliveryFact {
                terminal_sequence: 1,
                message: saved_message.clone(),
            },
        )
        .await?;
    assert_eq!(saved_after.message, saved_message);
    assert!(fixture.owner.close_session().await.is_empty());
    fixture.stop_writers().await?;
    resources.shutdown().await?;
    Ok(())
}

/// Persist the exact interrupted recipient state, then release its original writer. For the
/// pruned case, the bounded identity ledger no longer contains the accepted report.
async fn save_accepted_marker(
    store: &StudioStore,
    parent: &crate::Thread,
    message: &any_agent::thread::inbox::ThreadMessage,
    pending: &PendingNativeDelivery,
    pruned: bool,
) -> Result<()> {
    let mut state = store.state_for(&parent.workspace_id, &parent.id)?;
    let mut saved = state.load_current().await?.context("parent Current")?;
    if pruned {
        saved.state.inbox_sequence = 1025;
        saved.state.consumed_messages = 1025;
        saved.state.inbox = Default::default();
        saved.state.consumed_message_identities = Default::default();
    }
    let thread = AgentHost::restore_current(saved, None)?;
    let epoch = thread.runtime_epoch();
    state
        .attach_current(
            store.product().thread_persistence().clone(),
            None,
            epoch,
            crate::agent_host::current_writer::CurrentSource::from_thread(thread.clone()),
        )
        .await?;
    if !pruned {
        thread.send_message(message.clone()).await?;
    }
    let mut encoded = serde_json::to_value(pending)?;
    encoded["accepted"] = true.into();
    thread
        .mutate_extensions(vec![ExtensionMutation::Put {
            id: pending.extension_id(),
            expected_revision: None,
            payload: OpaquePayload::new(
                PENDING_NATIVE_DELIVERY_FORMAT,
                PENDING_NATIVE_DELIVERY_VERSION,
                serde_json::to_string(&encoded)?,
            )?,
        }])
        .await?;
    state
        .close_current(epoch, crate::thread_assembler::ClosePurpose::Preserve)
        .await
}

#[tokio::test]
async fn accepted_pending_replay_rejects_conflicting_resident_body_without_waking() -> Result<()> {
    // A cold receiver never wakes, even when the original live obligation requested a wake.
    for wake in [false, true] {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let parent = Fixture::protocol("parent", None);
        save_cold_thread(&store, &parent).await?;
        let original = report("original full report and old reportRef")?;
        let conflicting = report("different report under the same message ID")?;
        let pending = PendingNativeDelivery::from_terminal_message(conflicting, wake)?;
        save_accepted_marker(&store, &parent, &original, &pending, false).await?;
        let resources = close_factory(&store)?;
        let fixture = Fixture::new(store.clone())?;
        resources.install(&fixture.owner).await?;
        let result = fixture
            .owner
            .recover_pending_native_deliveries(&parent)
            .await;
        let saved = store
            .state_for(&parent.workspace_id, &parent.id)?
            .load_current()
            .await?
            .context("recovered parent Current")?;
        assert_eq!(saved.state.inbox.len(), 1);
        assert_eq!(saved.state.inbox[0].message, original);
        assert_eq!(saved.state.inbox_sequence, 1);
        assert!(
            saved.state.extensions.contains_key(&pending.extension_id()),
            "conflict must not discard the pending evidence"
        );
        assert!(fixture.owner.close_session().await.is_empty());
        fixture.stop_writers().await?;
        resources.shutdown().await?;
        let error = result.expect_err("accepted marker cannot hide a resident body conflict");
        assert!(format!("{error:#}").contains("conflicts with its resident inbox identity"));
    }
    Ok(())
}

#[tokio::test]
async fn accepted_pending_replay_cleans_up_without_readmitting_even_after_identity_pruning()
-> Result<()> {
    for pruned in [false, true] {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let parent = Fixture::protocol("parent", None);
        save_cold_thread(&store, &parent).await?;
        let original = report("unchanged full report and old reportRef")?;
        let pending = PendingNativeDelivery::from_terminal_message(original.clone(), true)?;
        save_accepted_marker(&store, &parent, &original, &pending, pruned).await?;
        let resources = close_factory(&store)?;
        let fixture = Fixture::new(store.clone())?;
        resources.install(&fixture.owner).await?;
        for _ in 0..2 {
            fixture
                .owner
                .recover_pending_native_deliveries(&parent)
                .await?;
        }
        let saved = store
            .state_for(&parent.workspace_id, &parent.id)?
            .load_current()
            .await?
            .context("recovered parent Current")?;
        assert!(!saved.state.extensions.contains_key(&pending.extension_id()));
        assert!(saved.model_call.is_none());
        assert!(saved.state.context.records.is_empty());
        assert_eq!(saved.state.wake_messages_through, 0);
        assert_eq!(saved.state.inbox_sequence, if pruned { 1025 } else { 1 });
        assert_eq!(saved.state.consumed_messages, if pruned { 1025 } else { 0 });
        if pruned {
            assert!(saved.state.inbox.is_empty());
            assert!(saved.state.consumed_message_identities.is_empty());
        } else {
            assert_eq!(saved.state.inbox.len(), 1);
            assert_eq!(saved.state.inbox[0].message, original);
        }
        assert!(fixture.owner.close_session().await.is_empty());
        fixture.stop_writers().await?;
        resources.shutdown().await?;
    }
    Ok(())
}

#[test]
fn pending_protocol_preserves_original_identity_and_rejects_tampering() -> Result<()> {
    let original = report("full body with preserved old reportRef and evidence")?;
    let pending = PendingNativeDelivery::from_terminal_message(original.clone(), true)?;
    let encoded = pending.encode()?;
    let decoded = PendingNativeDelivery::decode(&pending.extension_id(), &encoded)?;
    assert_eq!(decoded.message(), &original);
    assert_eq!(decoded.message().digest(), original.digest());
    assert!(
        PendingNativeDelivery::decode("studio.pending-native-delivery:wrong", &encoded).is_err()
    );
    for (field, replacement, diagnostic) in [
        (
            "messageDigest",
            serde_json::json!("sha256:wrong"),
            "digest differs",
        ),
        (
            "source",
            serde_json::json!({
                "kind": "terminal", "detail": {"child_id": "other", "terminal_sequence": 1}
            }),
            "parent report pending identity mismatch",
        ),
    ] {
        let mut tampered = serde_json::to_value(&pending)?;
        tampered[field] = replacement;
        let payload = OpaquePayload::new(
            PENDING_NATIVE_DELIVERY_FORMAT,
            1,
            serde_json::to_string(&tampered)?,
        )?;
        let error = PendingNativeDelivery::decode(&pending.extension_id(), &payload).unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{field}: {error:#}");
    }
    Ok(())
}

#[tokio::test]
async fn durable_terminal_recovers_before_first_recipient_pending_flush() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    // The reopen below restores an existing installation, which requires both databases.
    let paths = crate::studio::paths::StudioPaths::from_home(temp.path().to_owned());
    crate::studio::storage::calls::CallsStore::prepare(&paths.calls_database())
        .await?
        .close()
        .await?;
    let parent = Fixture::protocol("parent", None);
    let child = Fixture::protocol("child", Some("parent"));
    save_cold_thread(&store, &parent).await?;
    save_cold_thread(&store, &child).await?;
    let original = report("durable terminal before the first recipient pending flush")?;
    save_terminal_report(&store, &child, original.clone()).await?;
    // Both original producers are joined; recovery opens persisted databases and Current afresh.
    drop(store);
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let resources = close_factory(&store)?;
    let fixture = Fixture::new(store.clone())?;
    resources.install(&fixture.owner).await?;
    assert_eq!(
        fixture.owner.acknowledge_parent_reports(&child).await?,
        ParentReportAcknowledgement::Proven
    );
    let identity = current_message_identity(&store, "parent", &original.id)
        .await?
        .context("original frozen report recovered")?;
    assert_eq!(identity.sequence, 1);
    assert_eq!(identity.digest, original.digest());
    let current = store
        .state_for(&parent.workspace_id, &parent.id)?
        .load_current()
        .await?
        .context("parent Current")?;
    assert_eq!(current.state.inbox[0].message, original);
    assert!(
        fixture
            .owner
            .saved_native_terminal_obligations(&child)
            .await?
            .is_empty()
    );
    assert!(
        fixture
            .owner
            .pending_native_deliveries(&parent)
            .await?
            .is_empty()
    );
    assert!(fixture.owner.close_session().await.is_empty());
    fixture.stop_writers().await?;
    resources.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn source_ack_survives_restart_after_recipient_cleanup_and_identity_pruning() -> Result<()> {
    for before_source_ack in [false, true] {
        replay_after_recipient_acceptance(before_source_ack).await?;
    }
    Ok(())
}

async fn replay_after_recipient_acceptance(before_source_ack: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("data/studio.sqlite");
    let store = StudioStore::open(path.clone()).await?;
    let parent = Fixture::protocol("parent", None);
    let child = Fixture::protocol("child", Some("parent"));
    save_cold_thread(&store, &parent).await?;
    save_cold_thread(&store, &child).await?;
    let original = report("accepted report before terminal owner settled")?;
    save_terminal_report(&store, &child, original.clone()).await?;
    if before_source_ack {
        // The atomic recipient acceptance was saved, but the independent source ACK was not.
        // Keep the original wake=true marker: cold recovery must not replace it with wake=false.
        let pending = PendingNativeDelivery::from_terminal_message(original.clone(), true)?;
        save_accepted_marker(&store, &parent, &original, &pending, false).await?;
    }
    {
        let resources = close_factory(&store)?;
        let fixture = Fixture::new(store.clone())?;
        resources.install(&fixture.owner).await?;
        // Recipient acceptance/cleanup completes, but the terminal operation has not yet settled.
        let services = fixture.owner.0.state().host.agent_services.clone().unwrap();
        if !before_source_ack {
            services
                .redeliver_parent_report(&fixture.owner, &parent.id, original.clone())
                .await?;
        }
        assert_eq!(
            fixture
                .owner
                .native_terminal_parent_accepted(&child.id, &original)
                .await?,
            !before_source_ack,
        );
        assert_eq!(
            fixture
                .owner
                .saved_native_terminal_obligations(&child)
                .await?
                .len(),
            1
        );
        assert_eq!(
            fixture
                .owner
                .pending_native_deliveries(&parent)
                .await?
                .len(),
            usize::from(before_source_ack),
        );
        assert!(fixture.owner.close_session().await.is_empty());
        fixture.stop_writers().await?;
        resources.shutdown().await?;
    }
    // A later model-confirmed checkpoint may have pruned both body and finite identity ledger.
    let mut state = store.state_for(&parent.workspace_id, &parent.id)?;
    let mut current = state
        .load_current()
        .await?
        .context("accepted parent Current")?;
    current.state.inbox = Default::default();
    current.state.consumed_messages = 1;
    current.state.consumed_message_identities = Default::default();
    let thread = AgentHost::restore_current(current, None)?;
    let epoch = thread.runtime_epoch();
    state
        .attach_current(
            store.product().thread_persistence().clone(),
            None,
            epoch,
            crate::agent_host::current_writer::CurrentSource::from_thread(thread),
        )
        .await?;
    state
        .close_current(epoch, crate::thread_assembler::ClosePurpose::Preserve)
        .await?;
    drop(state);
    drop(store);
    let store = StudioStore::open(path).await?;
    let resources = close_factory(&store)?;
    let fixture = Fixture::new(store.clone())?;
    resources.install(&fixture.owner).await?;
    assert_eq!(
        fixture.owner.acknowledge_parent_reports(&child).await?,
        ParentReportAcknowledgement::Proven
    );
    fixture.owner.acknowledge_parent_reports(&child).await?;
    let current = store
        .state_for(&parent.workspace_id, &parent.id)?
        .load_current()
        .await?
        .context("parent after repeated recovery")?;
    assert_eq!(current.state.inbox_sequence, 1);
    assert_eq!(current.state.consumed_messages, 1);
    assert!(current.state.inbox.is_empty());
    assert!(
        fixture
            .owner
            .saved_native_terminal_obligations(&child)
            .await?
            .is_empty()
    );
    assert!(fixture.owner.close_session().await.is_empty());
    fixture.stop_writers().await?;
    resources.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn terminal_obligation_keeps_typed_finish_and_authority_after_current_changes() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("data/studio.sqlite");
    let store = StudioStore::open(path.clone()).await?;
    // The reopen below reads an existing installation, which requires both databases.
    let paths = crate::studio::paths::StudioPaths::from_home(temp.path().to_owned());
    crate::studio::storage::calls::CallsStore::prepare(&paths.calls_database())
        .await?
        .close()
        .await?;
    let parent = Fixture::protocol("parent", None);
    let child = Fixture::protocol("child", Some("parent"));
    save_cold_thread(&store, &parent).await?;
    save_cold_thread(&store, &child).await?;
    let original = report("frozen review report")?;
    let finish = Arc::new(pl_tool::finish_turn::SavedFinishTurn {
        message: "original typed findings".into(),
        review: Some(pl_tool::finish_turn::ReviewResult {
            disposition: pl_tool::finish_turn::ReviewDisposition::NeedsChanges,
            summary: "original summary".into(),
            reviewed_version: "original reviewed version".into(),
        }),
        feedback_message: Some("original frozen feedback wrapper".into()),
    });
    crate::studio::storage::thread_writer::storage_fault_tests::save_terminal_report_with_finish(
        &store,
        &child,
        original.clone(),
        Some(finish.clone()),
    )
    .await?;
    let mut state = store.state_for(&child.workspace_id, &child.id)?;
    let mut later = state.load_current().await?.context("child Current")?;
    let old_workspace = later
        .state
        .extensions
        .remove(crate::studio::workspace_receipt::EXTENSION)
        .context("original authority")?;
    let thread = AgentHost::restore_current(later, None)?;
    let epoch = thread.runtime_epoch();
    state
        .attach_current(
            store.product().thread_persistence().clone(),
            None,
            epoch,
            crate::agent_host::current_writer::CurrentSource::from_thread(thread),
        )
        .await?;
    state
        .close_current(epoch, crate::thread_assembler::ClosePurpose::Preserve)
        .await?;
    drop(state);
    drop(store);
    let store = StudioStore::open(path).await?;
    let reader = store.open_history_reader(&child.id).await?;
    let event = reader
        .read_event(
            format!("native_terminal_obligation:{}", original.id),
            crate::history::HistoryDemand::default(),
        )
        .await?;
    reader.close().await;
    let envelope: serde_json::Value = serde_json::from_str(&event.payload_json)?;
    let resources = pl_studio_storage::resource_store::FileResourceStore::new(
        store.product().session_resources_dir(&child.id)?,
    );
    let bytes = crate::studio::history_resources::read_material(
        &resources,
        &envelope["content"]["obligation"],
        None,
    )
    .await?
    .context("persisted obligation")?;
    let obligation: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert!(
        obligation.get("message").is_none(),
        "obligation must not duplicate the full message"
    );
    assert_eq!(obligation["messageId"], original.id);
    assert_eq!(
        obligation["reportEventId"],
        format!("parent_report:{}", original.id)
    );
    assert!(!std::str::from_utf8(&bytes)?.contains("frozen review report"));
    let obligations =
        crate::studio::session_runtime::native_terminal::saved_obligations(&store, &child).await?;
    assert_eq!(obligations.len(), 1);
    let frozen = serde_json::to_value(&obligations[0])?;
    assert_eq!(frozen["message"], serde_json::to_value(original)?);
    assert_eq!(frozen["finish"], serde_json::to_value(finish)?);
    assert_eq!(
        frozen["authority"]["workspace"],
        serde_json::to_value(old_workspace)?
    );
    Ok(())
}

#[tokio::test]
async fn live_terminal_waits_for_exact_source_history_handoff_before_recipient_acceptance()
-> Result<()> {
    use crate::studio::session_runtime::{
        agent_review::ReviewDeliverySource,
        review_dispatch::{TerminalAuthority, TerminalDelivery},
        wake_leases::NativeTerminalSettlement,
    };
    use sea_orm::{SqliteTransactionMode, TransactionOptions, TransactionTrait};
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let parent = Fixture::protocol("parent", None);
    let child = Fixture::protocol("child", Some("parent"));
    save_cold_thread(&store, &parent).await?;
    save_cold_thread(&store, &child).await?;
    let original = report("writer fence exact original")?;
    let (sink, write, prepared) =
        crate::studio::storage::thread_writer::storage_fault_tests::stage_terminal_report(
            &store,
            &child,
            original.clone(),
            None,
        )
        .await?;
    let channel = store
        .product()
        .thread_persistence()
        .history_channel(&child.id);
    let authority = Arc::new(TerminalAuthority::capture(&write.state)?);
    sink.admit_export(&child.id, write.clone())?;
    let database = store
        .product()
        .session_paths(&child.workspace_id, &child.id)?
        .history_database();
    let blocker = sea_orm::Database::connect(
        crate::studio::paths::sqlite_file_options(
            &database,
            crate::studio::paths::SqliteFileMode::Create,
            |options| options,
        )
        .await?,
    )
    .await?;
    let transaction = blocker
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    // The reliable handoff is accepted, but its actual source SQLite transaction cannot commit.
    channel.accept_prepared(&write, prepared)?;
    let resources = close_factory(&store)?;
    let fixture = Fixture::new(store.clone())?;
    resources.install(&fixture.owner).await?;
    fixture
        .owner
        .start_terminal_delivery(Arc::new(TerminalDelivery {
            thread: child.clone(),
            sequence: 1,
            authority,
            original: Arc::new(original.clone()),
            finish: None,
            source: ReviewDeliverySource::LiveTerminal,
            revocation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            channel: Some(channel.clone()),
            wake: true,
            settlement: NativeTerminalSettlement::DrainExisting,
            _material: None,
        }))
        .await?;
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(150),
            fixture.owner.join_review_delivery(&child.id)
        )
        .await
        .is_err(),
        "undurable source handoff must keep terminal delivery pending"
    );
    assert!(
        current_message_identity(&store, &parent.id, &original.id)
            .await?
            .is_none()
    );
    assert!(
        !fixture
            .owner
            .native_terminal_parent_accepted(&child.id, &original)
            .await?
    );
    transaction.commit().await?;
    blocker.close().await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        fixture.owner.join_review_delivery(&child.id),
    )
    .await??;
    let identity = current_message_identity(&store, &parent.id, &original.id)
        .await?
        .context("report accepted after exact source fence")?;
    assert_eq!(identity.sequence, 1);
    assert_eq!(identity.digest, original.digest());
    assert!(
        fixture
            .owner
            .saved_native_terminal_obligations(&child)
            .await?
            .is_empty()
    );
    assert!(fixture.owner.close_session().await.is_empty());
    fixture.stop_writers().await?;
    channel.stop_and_join().await?;
    resources.shutdown().await?;
    Ok(())
}
