use super::*;
use crate::resource_store::RESOURCE_ID_PREFIX;
use any_agent::{
    context::{ContextRecord, ContextSource},
    thread::{RuntimeFact, ToolDelivery, ToolDeliveryTarget, ToolOutcome},
    tool::ToolOutput,
};
use pl_model::{completion::AttachmentModality, runtime::attachment_content};

const MATERIAL: &[u8] = b"complete retained attachment";

fn asset_path(directory: &std::path::Path, reference: &ResourceReference) -> std::path::PathBuf {
    directory.join("resources").join(
        reference
            .id()
            .strip_prefix(RESOURCE_ID_PREFIX)
            .expect("FileResourceStore identity"),
    )
}

#[tokio::test]
async fn verified_resources_are_reused_only_for_the_same_reference_and_owner() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = FileResourceStore::new(directory.path().join("resources"));
    let reference = store
        .retain_bytes(Arc::from(MATERIAL), "application/octet-stream")
        .await?;
    let projected = attachment_content(reference.clone(), AttachmentModality::File)?;
    let mut current = ThreadCurrent::new("attachment-current".into(), RuntimeEpoch::new());
    current.state.context.records = vec![ContextRecord {
        id: "confirmed-input".into(),
        turn_id: None,
        source: ContextSource::User,
        content: vec![ContextContent::Resource {
            reference: reference.clone(),
        }],
        tool_calls: Vec::new(),
        tool_data: Default::default(),
    }]
    .into();
    current.state.deliveries = vec![ToolDelivery {
        target: ToolDeliveryTarget::Inbox {
            message_id: "known-result".into(),
        },
        call_id: "completed-call".into(),
        tool_id: "media-tool".into(),
        output: ToolOutput::from_data("complete producer result".into(), Vec::new()),
        delivered_context: vec![projected.clone()],
        outcome: ToolOutcome::Succeeded,
        cancellation_cause: None,
    }]
    .into();
    current.state.runtime_facts = vec![RuntimeFact {
        source_id: "same-attachment".into(),
        content: vec![projected],
    }]
    .into();
    let mut verified = VerifiedResources::new();
    verify_recovery_resources(&current, &store, &mut verified, CancellationToken::new()).await?;
    assert_eq!(verified.len(), 1, "aliases use the same verified identity");
    std::fs::remove_file(asset_path(directory.path(), &reference))?;
    verify_recovery_resources(&current, &store, &mut verified, CancellationToken::new()).await?;
    assert!(
        verify_recovery_resources(
            &current,
            &store,
            &mut VerifiedResources::new(),
            CancellationToken::new()
        )
        .await
        .is_err(),
        "a fresh owner must verify the resource again"
    );

    let invalid = ResourceReference::new(
        reference.id().into(),
        reference.byte_len() + 1,
        reference.media_type().into(),
    )?;
    current.state.runtime_facts = vec![RuntimeFact {
        source_id: "different-length".into(),
        content: vec![attachment_content(invalid, AttachmentModality::File)?],
    }]
    .into();
    assert!(
        verify_recovery_resources(&current, &store, &mut verified, CancellationToken::new())
            .await
            .is_err()
    );
    current.state.context.records = Default::default();
    current.state.runtime_facts = Arc::from([]);
    current.state.deliveries = Arc::from([]);
    verify_recovery_resources(&current, &store, &mut verified, CancellationToken::new()).await?;
    assert!(
        verified.is_empty(),
        "unreferenced identities must be evicted"
    );
    Ok(())
}
