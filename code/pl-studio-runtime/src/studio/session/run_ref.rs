//! Opaque, owner-derived identities of accepted collaboration runs.

pub(crate) use pl_studio_session::native_report::native_run_ref as native;

pub(crate) fn acp(generation: &str, instance: u64, sequence: u64) -> String {
    format!(
        "run.acp.v1.{}:{generation}:{instance}:{sequence}",
        generation.len()
    )
}

use any_agent::thread::{
    AgentHost, ThreadError,
    inbox::ThreadMessage,
    observe::{ObserveTarget, SettledTarget},
    task::TaskStatus,
};

pub(super) async fn publish_report(
    owner: &AgentHost,
    message: ThreadMessage,
    run_refs: impl IntoIterator<Item = String>,
    status: TaskStatus,
) -> Result<(), ThreadError> {
    let evidence_enabled = tracing::enabled!(
        target: "pl_studio_runtime::acp_host_call_evidence",
        tracing::Level::TRACE
    );
    let settled: Vec<_> = run_refs
        .into_iter()
        .map(|run_ref| SettledTarget {
            target: ObserveTarget::WakeKey(run_ref),
            status,
            reference: Some(message.id.clone()),
        })
        .collect();
    let evidence = (evidence_enabled && !settled.is_empty()).then(|| {
        let run_refs: Vec<_> = settled
            .iter()
            .filter_map(|target| match &target.target {
                ObserveTarget::WakeKey(run_ref) => Some(run_ref),
                ObserveTarget::Task(_) => None,
            })
            .collect();
        serde_json::json!({
            "kind": "acp_wait_fact",
            "version": 1,
            "fact": "childReportPublished",
            "runRefs": run_refs,
            "reportRef": message.id,
            "status": status,
        })
    });
    owner
        .publish_external_report(message, settled, status != TaskStatus::Succeeded)
        .await?;
    // An idempotent replay carries the same frozen report identity. Consumers
    // count the reportRef/runRef relationship once, not the number of receipts.
    if let Some(evidence) = evidence {
        tracing::trace!(
            target: "pl_studio_runtime::acp_host_call_evidence",
            record_json = %evidence,
            "acp_wait_fact"
        );
    }
    Ok(())
}

/// Read typed fields from the already frozen Native report, not its model-facing body or
/// the child's latest state. Recovery and live delivery then use the same exact identities.
pub(super) async fn publish_native_report(
    owner: &AgentHost,
    message: ThreadMessage,
) -> anyhow::Result<Result<(), ThreadError>> {
    let (run_refs, status) =
        pl_studio_session::native_report::read_terminal_receipt(&message.payload)?;
    Ok(publish_report(owner, message, run_refs, status).await)
}
