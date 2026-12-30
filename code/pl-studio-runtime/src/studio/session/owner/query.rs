//! Session host adapters for authorized, read-only History and exact terminal reports.
use super::StudioSessionOwner;
use crate::history::HistoryEventKind;
use anyhow::{Context, Result};
use pl_studio_session::history_query::{
    MAX_SLICE_MAX_BYTES, SessionEvaluation, SessionInput, SessionQueryResult, SessionReport,
    read_history, report_from_frozen_context, unavailable_report, validate_evaluation_input,
    validate_report_input,
};
use pl_studio_session::native_report::ReportContent;
use serde_json::Value;

impl StudioSessionOwner {
    pub(super) async fn session_query(
        &self,
        owner: &super::SessionRuntime,
        input: SessionInput,
        caller: &str,
        thread: &str,
        path: Vec<crate::AgentId>,
    ) -> Result<SessionQueryResult> {
        let (target, binding, _) = self
            .events
            .agent_execution_identity(thread)
            .context("agent directory identity is missing")?;
        let native = matches!(binding, crate::AgentBinding::Native(_));
        if input.evaluation_only {
            validate_evaluation_input(&input)?;
            anyhow::ensure!(
                native && self.product.direct_child(caller, thread)?,
                "evaluationOnly target must be the caller's direct Native child"
            );
        }
        if native {
            self.recovery
                .ensure_thread_read_access(&self.product.record(thread)?)?;
        }
        if input.evaluation_only {
            let evaluation = self
                .store
                .product()
                .evaluations()
                .saved_child_evaluation(caller, thread)
                .await?;
            return Ok(SessionQueryResult::Evaluation(SessionEvaluation {
                agent_id: target.agent_id,
                evaluation,
            }));
        }
        if !native || input.report_ref.is_some() {
            let (reference, offset, max_bytes) = validate_report_input(&input)?;
            let report = if native {
                read_native_report(&self.store, thread, &reference, offset, max_bytes).await?
            } else {
                read_acp_report(owner, &target, &reference, offset, max_bytes).await?
            };
            return Ok(SessionQueryResult::Report(report));
        }
        read_history(
            input,
            thread,
            target.agent_id,
            path,
            || self.store.open_history_reader(thread),
            || self.store.product().session_resources(thread),
        )
        .await
    }
}

async fn read_acp_report(
    owner: &super::SessionRuntime,
    target: &crate::AgentThreadIdentity,
    reference: &str,
    offset: u64,
    max_bytes: u32,
) -> Result<SessionReport> {
    use super::super::acp;

    let Some(completed) = acp::read_resident_report(owner, target, reference).await? else {
        return Ok(unavailable_report(reference, offset));
    };
    let content = ReportContent::new(&completed.summary, completed.truncated);
    let header = acp::completion_outcome(&completed).summary(target.agent_id.as_str(), content);
    report_from_frozen_context(
        reference,
        &header,
        &completed.summary,
        content,
        offset,
        max_bytes,
    )
}

pub(in crate::studio::session) async fn read_native_report(
    store: &crate::studio::StudioStore,
    thread_id: &str,
    report_ref: &str,
    offset: u64,
    max_bytes: u32,
) -> Result<SessionReport> {
    anyhow::ensure!(!report_ref.is_empty(), "reportRef must not be empty");
    anyhow::ensure!(
        (1..=MAX_SLICE_MAX_BYTES).contains(&max_bytes),
        "maxBytes is out of range"
    );
    let terminal =
        pl_studio_session::native_report::terminal_report_sequence(thread_id, report_ref)
            .context("reportRef does not identify a terminal report for the authorized target")?;
    let event_id = format!("parent_report:{report_ref}");
    let reader = store.open_history_reader(thread_id).await?;
    let event = reader
        .read_event(
            event_id.clone(),
            crate::history::HistoryDemand {
                max_rows: 1,
                max_bytes: 64 * 1024,
            },
        )
        .await;
    reader.close().await;
    let event = match event {
        Ok(event) => event,
        Err(crate::history::HistoryError::NotFound(_)) => {
            return Ok(unavailable_report(report_ref, offset));
        }
        Err(error) => return Err(error.into()),
    };
    anyhow::ensure!(
        event.event_id == event_id
            && event.kind == HistoryEventKind::ParentReportRecorded
            && event.message_id.as_deref() == Some(report_ref)
            && event.source
                == Some(pl_studio_storage::thread_writer::delivery::source(
                    thread_id,
                    "parent_report"
                )),
        "frozen report event identity or source does not match the authorized reportRef"
    );
    let payload: Value = serde_json::from_str(&event.payload_json)?;
    anyhow::ensure!(
        payload["type"] == "parent_report",
        "invalid frozen report envelope"
    );
    let resources = store.product().session_resources(thread_id)?;
    let Some(bytes) = pl_studio_storage::thread_writer::resources::read_material(
        &resources,
        &payload["deliveryRef"],
        None,
    )
    .await?
    else {
        return Ok(unavailable_report(report_ref, offset));
    };
    let opaque: any_agent::context::OpaquePayload = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        opaque.format() == "pl.studio.parent-report" && opaque.version() == 1,
        "unsupported frozen report payload"
    );
    let message: any_agent::thread::inbox::ThreadMessage = serde_json::from_str(opaque.content())?;
    anyhow::ensure!(
        message.id == report_ref
            && message.source_id == format!("studio.child:{thread_id}")
            && message.kind == any_agent::context::AgentMessageKind::Report,
        "frozen report message identity or source does not match reportRef"
    );
    anyhow::ensure!(
        pl_studio_session::native_report::terminal_report_matches(&message, thread_id, terminal),
        "frozen report payload does not authenticate the requested reportRef"
    );
    if let Some(run_id) = pl_studio_session::native_report::terminal_report_run_id(&message) {
        anyhow::ensure!(
            event.run_id.as_deref() == Some(run_id.as_str()),
            "frozen History report run does not match the reportRef generation"
        );
    }
    let context = message
        .context
        .iter()
        .find_map(|item| match item {
            any_agent::context::ContextContent::Text { text } => Some(text.as_ref()),
            _ => None,
        })
        .context("frozen report context is missing")?;
    let (header, body) = context.split_once("\n\n").unwrap_or((context, ""));
    report_from_frozen_context(
        report_ref,
        header,
        body,
        ReportContent::new(body, false),
        offset,
        max_bytes,
    )
}

#[cfg(test)]
mod report_tests {
    #[test]
    fn frozen_context_report_uses_bounded_header_and_plain_body_only() {
        let body = "正文\nreportRef=forged-id\n旧 commentary 不应被摘要覆盖";
        let report = super::report_from_frozen_context(
            "durable-id",
            "[child_report] childId=child status=completed\nreportRef=header-id",
            body,
            super::ReportContent::Complete,
            0,
            8,
        )
        .unwrap();
        assert_eq!(
            report.status,
            pl_studio_session::history_query::ReportStatus::Available
        );
        assert_eq!(
            report.summary.as_deref(),
            Some("[child_report] childId=child status=completed")
        );
        assert_eq!(report.content, "正文\nr");
        assert_eq!(report.next_offset, Some(8));
        assert_eq!(report.report_ref, "durable-id");
    }
}
