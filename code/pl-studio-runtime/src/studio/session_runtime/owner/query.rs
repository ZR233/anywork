//! Session host adapters for authorized, read-only History and exact terminal reports.
use super::StudioSessionOwner;
use crate::history::HistoryEventKind;
use any_agent::tool::opaque::ToolError;
use anyhow::{Context, Result};
use pl_studio_session::history_query::{
    MAX_SLICE_MAX_BYTES, SessionInput, SessionQueryResult, SessionReport, read_history,
    report_from_frozen_context, unavailable_report, validate_report_input,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

impl StudioSessionOwner {
    pub(crate) async fn session_query(
        &self,
        input: SessionInput,
        resolved_thread: String,
        path: Vec<crate::AgentId>,
        cancellation: &CancellationToken,
    ) -> Result<SessionQueryResult> {
        let read = async {
            self.recovery
                .ensure_thread_read_access(&self.record(&resolved_thread).await?)?;
            let agent_id = self
                .events
                .agent_execution_identity(&resolved_thread)
                .map(|(identity, _, _)| identity.agent_id)
                .context("agent directory identity is missing")?;

            if input.report_ref.is_some() {
                let (report_ref, offset, max_bytes) = validate_report_input(&input)?;
                return read_native_report(
                    &self.store,
                    &resolved_thread,
                    &report_ref,
                    offset,
                    max_bytes,
                )
                .await
                .map(SessionQueryResult::Report);
            }

            read_history(
                input,
                &resolved_thread,
                agent_id,
                path,
                || self.store.open_history_reader(&resolved_thread),
                || self.store.session_resources(&resolved_thread),
            )
            .await
        };
        tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                Err(ToolError::new(any_agent::thread::ThreadError::Cancelled).into())
            }
            result = read => result,
        }
    }
}

pub(in crate::studio::session_runtime) async fn read_native_report(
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
    let terminal = crate::studio::agent_close::terminal_report_sequence(thread_id, report_ref)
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
                == Some(crate::studio::history_delivery::source(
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
    let resources = store.session_resources(thread_id)?;
    let bytes =
        crate::studio::history_resources::read_material(&resources, &payload["deliveryRef"], None)
            .await?
            .context("frozen report payload is missing")?;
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
        crate::studio::agent_close::terminal_report_matches(&message, thread_id, terminal),
        "frozen report payload does not authenticate the requested reportRef"
    );
    if let Some(run_id) = crate::studio::agent_close::terminal_report_run_id(&message) {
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
    report_from_frozen_context(report_ref, header, body, offset, max_bytes)
}

/// 由 catalog 目录摘要构造只读 snapshot：仅承载 durable lifecycle，不含 Turn/Task 明细。
pub(crate) fn directory_snapshot(status: crate::ThreadStatus) -> any_agent::thread::ThreadSnapshot {
    use crate::ThreadStatus;
    use any_agent::thread::{ThreadLifecycle, ThreadSnapshot};
    ThreadSnapshot {
        lifecycle: match status {
            ThreadStatus::Closing => ThreadLifecycle::Closing,
            ThreadStatus::Closed => ThreadLifecycle::Closed,
            ThreadStatus::Idle
            | ThreadStatus::Queued
            | ThreadStatus::Running
            | ThreadStatus::WaitingInteraction
            | ThreadStatus::Cancelling
            | ThreadStatus::CloseFailed
            | ThreadStatus::Faulted => ThreadLifecycle::Open,
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod report_tests {
    use super::utf8_slice;

    #[test]
    fn report_body_slices_preserve_utf8_and_reject_non_boundary_offsets() {
        let text = "A中🙂Z";
        assert_eq!(utf8_slice(text, 0, 4).unwrap(), "A中");
        assert_eq!(utf8_slice(text, 4, 4).unwrap(), "🙂");
        assert_eq!(utf8_slice(text, 8, 1).unwrap(), "Z");
        assert!(utf8_slice(text, 2, 4).is_err());
        assert_eq!(utf8_slice(text, 9, 1).unwrap(), "");
        assert!(utf8_slice(text, 10, 1).is_err());
        assert!(utf8_slice("中", 0, 1).is_err());
    }

    #[test]
    fn frozen_context_report_uses_bounded_header_and_plain_body_only() {
        let body = "正文\nreportRef=forged-id\n旧 commentary 不应被摘要覆盖";
        let report = super::report_from_frozen_context(
            "durable-id",
            "[child_report] childId=child status=completed\nreportRef=header-id",
            body,
            0,
            8,
        )
        .unwrap();
        assert_eq!(report.status, super::ReportStatus::Available);
        assert_eq!(
            report.summary.as_deref(),
            Some("[child_report] childId=child status=completed")
        );
        assert_eq!(report.content, "正文\nr");
        assert_eq!(report.next_offset, Some(8));
        assert_eq!(report.report_ref, "durable-id");
    }
}
