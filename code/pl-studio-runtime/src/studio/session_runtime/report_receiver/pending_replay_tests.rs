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
        id: crate::studio::agent_close::terminal_report_id("child", 1),
        source_id: "studio.child:child".into(),
        payload: OpaquePayload::new("pl.studio.turn-report", 3, body.clone())?,
        context: vec![ContextContent::Text { text: body.into() }],
    })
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
            store.thread_persistence().clone(),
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
        resources.install(&fixture.owner)?;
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
        resources.install(&fixture.owner)?;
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
async fn terminal_history_without_pending_is_not_a_replay_authority() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let parent = Fixture::protocol("parent", None);
    let child = Fixture::protocol("child", Some("parent"));
    save_cold_thread(&store, &parent).await?;
    save_cold_thread(&store, &child).await?;
    let original = report("durable terminal before the first recipient pending flush")?;
    save_terminal_report(&store, &child, original.clone()).await?;
    let resources = close_factory(&store)?;
    let fixture = Fixture::new(store.clone())?;
    resources.install(&fixture.owner)?;
    assert_eq!(
        fixture.owner.acknowledge_parent_reports(&child).await?,
        ParentReportAcknowledgement::Absent
    );
    assert!(
        current_message_identity(&store, "parent", &original.id)
            .await?
            .is_none()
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
