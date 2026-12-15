use pl_studio_runtime::{
    AcpRunId, AcpSessionTarget, AgentId, AgentKey, Evidence, HistoryQuery, ObservationUnit,
    SessionId, Source, StudioRuntime,
};
use std::time::Duration;
use tokio::time::Instant;

/// Only the canonical, measured AGY prompt records are step evidence. A fresh scenario owns its
/// root session, so a single history page includes all its origin and continuation prompts.
pub async fn measured_steps(
    runtime: &StudioRuntime,
    target: &AcpSessionTarget,
    runs: &[AcpRunId],
    deadline: Instant,
) -> Option<u64> {
    if runs.is_empty() {
        return None;
    }
    let agent = AgentKey {
        session_id: SessionId::new(&target.session_id).ok()?,
        agent_id: AgentId::new(&target.agent_id).ok()?,
    };
    let references = runs
        .iter()
        .map(|run| format!("{}:{}", run.instance, run.sequence))
        .collect::<std::collections::BTreeSet<_>>();
    if references.len() != runs.len() {
        return None;
    }
    let limit = deadline.min(Instant::now() + Duration::from_secs(4));
    tokio::time::timeout_at(limit, async {
        loop {
            let page = runtime
                .statistics()
                .query_agent_history(agent.clone(), HistoryQuery::default())
                .await
                .ok()?;
            let mut record_ids = std::collections::BTreeSet::new();
            let mut total = Some(0u64);
            for reference in &references {
                let mut rows = page.items.iter().map(|row| &row.observation).filter(|row| {
                    row.unit == ObservationUnit::AcpPrompt
                        && row.correlation.run_id.as_ref() == Some(reference)
                });
                let count = rows.next().and_then(|row| {
                    (rows.next().is_none()
                        && row.source == Source::AgYLog
                        && row.evidence == Evidence::Measured
                        && record_ids.insert(&row.record_id))
                    .then_some(row.call_count)
                    .flatten()
                });
                total = total
                    .zip(count)
                    .and_then(|(sum, count)| sum.checked_add(count));
            }
            if total.is_some() {
                return total;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .ok()
    .flatten()
}
