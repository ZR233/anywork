use pl_studio_runtime::{
    history::{HistoryEvent, HistoryEventKind, HistoryLimits, HistoryStore, HistoryTimelineRole},
    resource_store::FileResourceStore,
};
use serde_json::{Value, json};

fn event(id: &str, role: HistoryTimelineRole, fields: Value) -> HistoryEvent {
    let mut event = HistoryEvent::new(id, HistoryEventKind::BackgroundDeliveryRecorded, role, 1);
    event.entity_id = Some(id.into());
    event.payload_schema = "anywork.event/3".into();
    let mut envelope = json!({
        "contract": "anywork.event/3", "type": "connection",
        "meta": {"entityId": id, "entityKind": "turnReceipt", "delivery": "independent", "state": {"kind": "unknown"}},
        "data": {}
    });
    envelope
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    event.payload_json = envelope.to_string();
    event
}

#[tokio::test]
async fn hidden_receipts_and_untrusted_tool_data_do_not_authorize_reads() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = HistoryStore::open(
        directory.path().join("history.sqlite"),
        "thread",
        HistoryLimits::default(),
    )
    .await?;
    let resources = FileResourceStore::new(directory.path().join("resources"));
    let secret = resources
        .store_bytes_if_non_empty(b"hidden secret", "text/plain")?
        .unwrap();
    let public = resources
        .store_bytes_if_non_empty(b"public stdout", "text/plain")?
        .unwrap();
    let secret_json = serde_json::to_value(&secret)?;
    let public_json = serde_json::to_value(&public)?;
    store.accept_batch(&[
        event("hidden", HistoryTimelineRole::Hidden, json!({"receiptRef": secret_json})),
        event("visible", HistoryTimelineRole::Boundary, json!({"toolData": {"copy": secret_json, "nested": {"copy": secret_json}}, "stdoutRef": public_json})),
    ]).await?;
    let reader = store.reader();
    assert!(
        reader
            .timeline_resource(&secret.resource_id)
            .await?
            .is_none()
    );
    assert_eq!(
        reader.timeline_resource(&public.resource_id).await?,
        Some(public)
    );
    assert!(reader.timeline_resource("../other-thread").await?.is_none());
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn resource_authorization_requires_an_independent_visible_product_slot_in_this_thread()
-> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let resources = FileResourceStore::new(directory.path().join("resources"));
    let store = HistoryStore::open(
        directory.path().join("local.sqlite"),
        "local",
        HistoryLimits::default(),
    )
    .await?;
    let other = HistoryStore::open(
        directory.path().join("other.sqlite"),
        "other",
        HistoryLimits::default(),
    )
    .await?;
    let make_ref = |label: &str| {
        Ok::<_, anyhow::Error>(
            resources
                .store_bytes_if_non_empty(label.as_bytes(), "text/plain")?
                .unwrap(),
        )
    };
    let receipt = make_ref("receipt")?;
    let direct_tool_data = make_ref("entire toolData node")?;
    let preview = make_ref("preview")?;
    let grandchild = make_ref("content grandchild")?;
    let hidden = make_ref("hidden otherwise authorizing slot")?;
    let other_thread = make_ref("other thread")?;
    let allowed = make_ref("direct content child")?;
    store
        .accept_batch(&[
            event(
                "receipt",
                HistoryTimelineRole::Boundary,
                json!({"receiptRef": receipt}),
            ),
            event(
                "opaque",
                HistoryTimelineRole::Boundary,
                json!({"toolData": direct_tool_data}),
            ),
            event(
                "preview",
                HistoryTimelineRole::Boundary,
                json!({"head":{"status":"completed","preview":preview}}),
            ),
            event(
                "content",
                HistoryTimelineRole::Boundary,
                json!({"content":{"deep":{"nested":grandchild},"direct":allowed}}),
            ),
            event(
                "hidden-slot",
                HistoryTimelineRole::Hidden,
                json!({"text":hidden}),
            ),
        ])
        .await?;
    other
        .accept_batch(&[event(
            "other-visible",
            HistoryTimelineRole::Boundary,
            json!({"text":other_thread}),
        )])
        .await?;
    let local_reader = store.reader();
    let other_reader = other.reader();
    assert_eq!(
        other_reader
            .timeline_resource(&other_thread.resource_id)
            .await?,
        Some(other_thread.clone())
    );
    for reference in [
        receipt,
        direct_tool_data,
        preview,
        grandchild,
        hidden,
        other_thread,
    ] {
        assert_eq!(
            local_reader
                .timeline_resource(&reference.resource_id)
                .await?,
            None,
            "unexpected grant for {reference:?}"
        );
    }
    assert_eq!(
        local_reader.timeline_resource(&allowed.resource_id).await?,
        Some(allowed)
    );
    local_reader.close().await;
    other_reader.close().await;
    store.close().await?;
    other.close().await?;
    Ok(())
}
